//! The SQLite index: schema, migrations and the connections.
//!
//! All writes go through one [`IndexWriter`] actor that owns the only write
//! connection on its own thread. [`Index`] itself keeps a read-only WAL
//! connection for queries, so readers see the last committed state and never
//! block the writer. [`Index`] is `Send` but not `Sync`: give it to one thread.
//!
//! The database location is chosen by the application layer (for Tauri, the
//! app data directory). By default staging is placed in a sibling `staging`
//! directory; applications can provide an explicit staging path.
//!
//! [`Index::reader`] returns an [`IndexReader`]: a read-only handle for the
//! engine (Phase B, decision D2). It exposes the read queries and the volume
//! model only, never a scan or a write.

mod interrupt;
mod migrations;
mod process_lock;
pub(crate) mod queries;
mod reader;
mod recovery;
mod sample;
mod staging;
mod volumes;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags};

use crate::fs::{Fs, RealFs};
use crate::jobs::{CleanupPermit, JobKind, JobLocks};
use crate::scan_workers::AbandonLedger;
use crate::staging_policy::{FreeSpace, StagingPolicy, SystemFreeSpace};
use crate::{Error, Result};
use process_lock::ProcessLock;

pub use migrations::LATEST_VERSION;
pub use queries::{
    CategoryTotal, Change, ChangeKind, DirectorySize, IndexedFile, LargeFile, RootTotals,
    ScanRecord, SizeStatistics,
};
pub use reader::IndexReader;
pub(crate) use sample::Sampled;
pub use sample::{SAMPLE_SIZE, SampleCheck};
pub use staging::{
    CompletedStage, StageMetadata, StageReader, StageStore, StagedChild, StagedChildKind,
    StagedDirectory,
};
pub(crate) use staging::{StageGuard, is_stage_full};
pub use volumes::{RootInfo, VolumeSample};
pub(crate) use writer::IndexWriter;

#[derive(Debug)]
pub struct Index {
    // Field order is the drop order: the read connection closes first, then the writer thread is
    // joined and its connection closes, then a scratch directory is removed, and only then is the
    // process lock released: nobody else can open the database while this one still has it open.
    /// Read-only connection for queries (see `connection`).
    reader: Connection,
    /// The actor that owns the only write connection.
    writer: IndexWriter,
    fs: Arc<dyn Fs>,
    /// One job per volume, and the abandoned-worker budget of each volume (see `jobs`).
    jobs: Arc<JobLocks>,
    /// Staging storage is colocated with the application-selected index directory.
    staging_dir: PathBuf,
    /// The database file, so that a session can open its own read connection.
    database_path: PathBuf,
    /// The private directory of an `open_in_memory` index; removed when the last index (or
    /// session) that shares it is dropped.
    _scratch: Option<Arc<ScratchDir>>,
    /// What a scan's stage may use (see `staging_policy`); copied into sessions.
    staging_policy: StagingPolicy,
    /// Where the staging disk's free space comes from.
    free_space: Arc<dyn FreeSpace>,
    /// The single-instance lock of the database file, shared with every session; `None` for
    /// throw-away indexes, whose files are private.
    _process_lock: Option<Arc<ProcessLock>>,
}

/// A private temporary directory holding the database, its WAL files and the staging directory of
/// an index opened with [`Index::open_in_memory`]. Removed on drop, on Linux and on Windows alike
/// (the connections are closed first because of the field order of [`Index`]).
#[derive(Debug)]
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create() -> Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "elora-index-scratch-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Index {
    /// Opens (creating if needed) the database file and migrates it to the latest schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Self::open_with_staging_dir(path, parent.join("staging"))
    }

    /// Opens the index with an explicit staging directory chosen by the application.
    pub fn open_with_staging_dir(
        path: impl AsRef<Path>,
        staging_dir: impl AsRef<Path>,
    ) -> Result<Self> {
        Self::init(
            path.as_ref(),
            staging_dir.as_ref().to_path_buf(),
            None,
            true,
        )
    }

    /// A throw-away index for tests and tooling. It is a regular WAL database in a private
    /// temporary directory (so it has the same reader/writer split as a real one), removed when
    /// the index is dropped.
    pub fn open_in_memory() -> Result<Self> {
        let scratch = ScratchDir::create()?;
        let database = scratch.0.join("index.db");
        let staging_dir = scratch.0.join("staging");
        Self::init(&database, staging_dir, Some(Arc::new(scratch)), false)
    }

    /// Opens the database. With `locked` (every real index) the process lock comes first: before
    /// the database is opened, migrated or recovered, so a second instance changes nothing.
    fn init(
        path: &Path,
        staging_dir: PathBuf,
        scratch: Option<Arc<ScratchDir>>,
        locked: bool,
    ) -> Result<Self> {
        let process_lock = if locked {
            Some(Arc::new(ProcessLock::acquire(path)?))
        } else {
            None
        };
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        // WAL: readers do not block the writer. NORMAL is safe with WAL
        // (a power loss can lose the last commit, never corrupt the file).
        let mode: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::System(format!(
                "could not enable WAL journal mode (got '{mode}')"
            )));
        }
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        migrations::migrate(&mut connection)?;
        if locked {
            recovery::recover_after_crash(&connection, &staging_dir)?;
        }

        // The reader is opened after the migrations, so it sees the final schema.
        let reader = open_reader(path)?;
        let writer = IndexWriter::start(connection)?;
        Ok(Self {
            reader,
            writer,
            fs: Arc::new(RealFs),
            jobs: JobLocks::new(),
            staging_dir,
            database_path: path.to_path_buf(),
            _scratch: scratch,
            staging_policy: StagingPolicy::default(),
            free_space: Arc::new(SystemFreeSpace),
            _process_lock: process_lock,
        })
    }

    /// A second `Index` over the same database for another thread (A3.4).
    ///
    /// It has a read connection of its own (connections are not shared between threads) and shares
    /// everything else with this index and its other sessions: the writer, the filesystem, the
    /// per-volume job locks and abandoned-worker budgets, the staging directory and, for a
    /// throw-away index, the scratch directory, which is removed once the last of them is dropped.
    /// Set the filesystem (`set_fs`) before creating sessions: a session shares the one it finds.
    pub fn session(&self) -> Result<Self> {
        Ok(Self {
            reader: open_reader(&self.database_path)?,
            writer: self.writer.clone(),
            fs: Arc::clone(&self.fs),
            jobs: Arc::clone(&self.jobs),
            staging_dir: self.staging_dir.clone(),
            database_path: self.database_path.clone(),
            _scratch: self._scratch.clone(),
            staging_policy: self.staging_policy,
            free_space: Arc::clone(&self.free_space),
            _process_lock: self._process_lock.clone(),
        })
    }

    /// Takes the volume for a cleanup (Phase C). It refuses at once with [`Error::VolumeBusy`], before
    /// anything reads, writes or touches the filesystem, while a scan or another cleanup of the same
    /// volume runs; other volumes are not affected. The permit releases the volume when dropped.
    pub fn begin_cleanup(&self, volume_id: crate::volume::VolumeId) -> Result<CleanupPermit> {
        self.jobs
            .try_acquire(volume_id, JobKind::Cleanup)
            .map(CleanupPermit::new)
    }

    /// The staging rules scans of this index follow.
    pub fn staging_policy(&self) -> StagingPolicy {
        self.staging_policy
    }

    /// Changes the staging rules (cap, free-space preflight). Set them before creating sessions:
    /// a session copies the policy it finds.
    pub fn set_staging_policy(&mut self, policy: StagingPolicy) {
        self.staging_policy = policy;
    }

    pub(crate) fn free_space(&self) -> &Arc<dyn FreeSpace> {
        &self.free_space
    }

    /// Replaces the source of the staging disk's free space (tests).
    #[cfg(test)]
    pub(crate) fn set_free_space(&mut self, free_space: Arc<dyn FreeSpace>) {
        self.free_space = free_space;
    }

    /// Threads left behind by earlier scans that are still blocked in OS calls (stuck workers and
    /// stuck probe threads), over all volumes. Each volume is bounded by
    /// [`abandon_cap`](crate::scan_workers::abandon_cap); a scan that could exceed its volume's
    /// limit is refused until some of them exit.
    pub fn abandoned_workers(&self) -> usize {
        self.jobs.abandoned_workers()
    }

    /// Lowers or raises the cap of abandoned workers (tests use small caps).
    #[cfg(test)]
    pub(crate) fn set_max_abandoned_workers(&self, cap: usize) {
        self.jobs.set_abandon_cap(cap);
    }

    /// The abandoned-worker ledger of one volume.
    pub(crate) fn abandon_ledger(&self, volume_id: crate::volume::VolumeId) -> Arc<AbandonLedger> {
        self.jobs.ledger(volume_id)
    }

    /// The job table shared with every session of this index.
    pub(crate) fn jobs(&self) -> &Arc<JobLocks> {
        &self.jobs
    }

    pub(crate) fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    pub fn schema_version(&self) -> Result<u32> {
        migrations::current_version(&self.reader)
    }

    /// The read-only connection, for the modules of this crate. Not exposed publicly: all queries
    /// live behind typed methods so the schema stays an implementation detail. It cannot write;
    /// every write goes through [`Index::writer`].
    pub(crate) fn connection(&self) -> &Connection {
        &self.reader
    }

    /// The write actor. Clone the handle to submit work from another thread.
    pub(crate) fn writer(&self) -> &IndexWriter {
        &self.writer
    }

    /// Whether `other` shares this index's writer, filesystem, job locks and scratch directory.
    #[cfg(test)]
    pub(crate) fn shares_state_with(&self, other: &Index) -> bool {
        self.writer.same_actor(&other.writer)
            && Arc::ptr_eq(&self.fs, &other.fs)
            && Arc::ptr_eq(&self.jobs, &other.jobs)
            && self.staging_dir == other.staging_dir
            && match (&self._scratch, &other._scratch) {
                (Some(first), Some(second)) => Arc::ptr_eq(first, second),
                (None, None) => true,
                _ => false,
            }
    }

    /// Runs SQL that changes the database on the writer thread (for tests that build fixtures).
    #[cfg(test)]
    pub(crate) fn test_batch(&self, sql: &str) -> Result<()> {
        let sql = sql.to_owned();
        self.writer.call(move |connection| {
            connection.execute_batch(&sql)?;
            Ok(())
        })
    }

    /// Runs one statement with parameters on the writer thread; returns the changed row count.
    #[cfg(test)]
    pub(crate) fn test_execute(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<usize> {
        let sql = sql.to_owned();
        let values = owned_values(params)?;
        self.writer.call(move |connection| {
            Ok(connection.execute(&sql, rusqlite::params_from_iter(values))?)
        })
    }

    /// Runs one `INSERT` on the writer thread; returns the new row id.
    #[cfg(test)]
    pub(crate) fn test_insert(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<i64> {
        let sql = sql.to_owned();
        let values = owned_values(params)?;
        self.writer.call(move |connection| {
            connection.execute(&sql, rusqlite::params_from_iter(values))?;
            Ok(connection.last_insert_rowid())
        })
    }

    /// The filesystem the scanner, the duplicate finder and the sample check read.
    pub(crate) fn fs(&self) -> &Arc<dyn Fs> {
        &self.fs
    }

    /// Replaces the filesystem access (the default is the real filesystem).
    /// For tests and tooling that simulate devices.
    pub fn set_fs(&mut self, fs: Arc<dyn Fs>) {
        self.fs = fs;
    }
}

/// Copies borrowed SQL parameters so they can travel to the writer thread.
#[cfg(test)]
fn owned_values(params: &[&dyn rusqlite::ToSql]) -> Result<Vec<rusqlite::types::Value>> {
    use rusqlite::types::{ToSqlOutput, Value, ValueRef};
    params
        .iter()
        .map(|param| match param.to_sql()? {
            ToSqlOutput::Owned(value) => Ok(value),
            ToSqlOutput::Borrowed(value) => Ok(match value {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(integer) => Value::Integer(integer),
                ValueRef::Real(real) => Value::Real(real),
                ValueRef::Text(text) => Value::Text(String::from_utf8_lossy(text).into_owned()),
                ValueRef::Blob(blob) => Value::Blob(blob.to_vec()),
            }),
            _ => Err(Error::System("unsupported test parameter".into())),
        })
        .collect()
}

/// A read-only WAL connection to the index database.
fn open_reader(path: &Path) -> Result<Connection> {
    let reader = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    reader.busy_timeout(std::time::Duration::from_secs(5))?;
    reader.pragma_update(None, "query_only", true)?;
    Ok(reader)
}

/// Current time as Unix seconds.
pub(crate) fn unix_now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// `u64` byte counts to SQLite's signed integer.
pub fn to_sql_integer(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::System("size exceeds SQLite integer range".into()))
}

/// SQLite's signed integer to a `u64` byte count.
pub fn from_sql_integer(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::System("database contains a negative size".into()))
}

#[cfg(test)]
mod tests {
    use super::migrations::{MIGRATIONS, Migration, current_version, migrate_with};
    use super::*;
    use crate::volume::VolumeId;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "elora-index-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn table_names(index: &Index) -> Vec<String> {
        let mut statement = index
            .connection()
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    fn add_volume(index: &Index, id: i64) {
        index
            .test_execute(
                "INSERT OR IGNORE INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (?1, 'weak', 0, 0)",
                rusqlite::params![id],
            )
            .unwrap();
    }

    /// A root (scan scope) inside volume 1, which is created on demand.
    fn add_root(index: &Index, scope: &str) -> i64 {
        add_volume(index, 1);
        index
            .test_insert(
                "INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, ?1, 0)",
                rusqlite::params![scope],
            )
            .unwrap()
    }

    fn add_entry(
        index: &Index,
        root: i64,
        parent: Option<i64>,
        name: &str,
        is_dir: bool,
        size: i64,
    ) -> Result<i64> {
        index.test_insert(
            "INSERT INTO entries (root_id, parent_id, name, is_dir, size) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![root, parent, name, is_dir, size],
        )
    }

    #[test]
    fn index_accepts_an_application_selected_staging_directory() {
        let temp = TempDir::new("explicit-staging");
        let index_path = temp.file("index.db");
        let staging_dir = temp.file("private-staging");
        let index = Index::open_with_staging_dir(&index_path, &staging_dir).unwrap();
        assert_eq!(index.staging_dir(), staging_dir.as_path());
    }

    #[test]
    fn fresh_database_is_at_the_latest_version_with_all_tables() {
        let index = Index::open_in_memory().unwrap();
        assert_eq!(index.schema_version().unwrap(), LATEST_VERSION);
        assert_eq!(
            table_names(&index),
            [
                "changes",
                "entries",
                "roots",
                "scans",
                "volume_samples",
                "volumes"
            ]
        );
    }

    #[test]
    fn file_database_uses_wal_and_persists_between_opens() {
        let dir = TempDir::new("persist");
        let path = dir.file("index.db");
        {
            let index = Index::open(&path).unwrap();
            let mode: String = index
                .connection()
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
            add_root(&index, "C:\\");
        }
        let index = Index::open(&path).unwrap();
        assert_eq!(index.schema_version().unwrap(), LATEST_VERSION);
        let count: i64 = index
            .connection()
            .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn refuses_a_database_from_a_newer_version() {
        let dir = TempDir::new("newer");
        let path = dir.file("index.db");
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(&format!("PRAGMA user_version = {}", LATEST_VERSION + 1))
                .unwrap();
        }
        match Index::open(&path) {
            Err(Error::DatabaseTooNew { found, supported }) => {
                assert_eq!(found, LATEST_VERSION + 1);
                assert_eq!(supported, LATEST_VERSION);
            }
            other => panic!("expected DatabaseTooNew, got {other:?}"),
        }
    }

    #[test]
    fn a_failing_migration_rolls_back_and_keeps_the_previous_version() {
        let mut connection = Connection::open_in_memory().unwrap();
        let migrations = [
            Migration::new("CREATE TABLE a (id INTEGER PRIMARY KEY);"),
            Migration::new("CREATE TABLE b (id INTEGER PRIMARY KEY); THIS IS NOT SQL;"),
        ];
        assert!(migrate_with(&mut connection, &migrations).is_err());
        assert_eq!(current_version(&connection).unwrap(), 1);
        let has_b: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_b, 0, "partial migration must be rolled back");
    }

    #[test]
    fn migrations_apply_only_the_missing_steps() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate_with(
            &mut connection,
            &[Migration::new("CREATE TABLE a (id INTEGER);")],
        )
        .unwrap();
        migrate_with(
            &mut connection,
            &[
                Migration::new("CREATE TABLE a (id INTEGER);"),
                Migration::new("CREATE TABLE b (id INTEGER);"),
            ],
        )
        .unwrap();
        assert_eq!(current_version(&connection).unwrap(), 2);
    }

    #[test]
    fn deleting_a_root_cascades_to_entries_scans_and_changes() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "C:\\");
        let top = add_entry(&index, root, None, "C:\\", true, 0).unwrap();
        add_entry(&index, root, Some(top), "a.txt", false, 10).unwrap();
        let scan = index
            .test_insert(
                "INSERT INTO scans (root_id, started_at) VALUES (?1, 0)",
                rusqlite::params![root],
            )
            .unwrap();
        index
            .test_execute(
                "INSERT INTO changes (scan_id, kind, path, is_dir) VALUES (?1, 'added', 'C:\\a.txt', 0)",
                rusqlite::params![scan],
            )
            .unwrap();

        index
            .test_execute("DELETE FROM roots WHERE id = ?1", rusqlite::params![root])
            .unwrap();

        for table in ["entries", "scans", "changes"] {
            let count: i64 = index
                .connection()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table} must be empty after the root is deleted");
        }
    }

    #[test]
    fn deleting_a_directory_removes_its_descendants() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "C:\\");
        let top = add_entry(&index, root, None, "C:\\", true, 0).unwrap();
        let dir = add_entry(&index, root, Some(top), "dir", true, 0).unwrap();
        add_entry(&index, root, Some(dir), "f.bin", false, 5).unwrap();
        index
            .test_execute("DELETE FROM entries WHERE id = ?1", rusqlite::params![dir])
            .unwrap();
        let count: i64 = index
            .connection()
            .query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn names_are_unique_within_a_directory_and_roots_have_one_top_row() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "");
        let top = add_entry(&index, root, None, "", true, 0).unwrap();
        add_entry(&index, root, Some(top), "same", false, 1).unwrap();
        assert!(add_entry(&index, root, Some(top), "same", false, 2).is_err());
        assert!(add_entry(&index, root, None, "", true, 0).is_err());
    }

    #[test]
    fn check_constraints_reject_invalid_values() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "C:\\");
        let top = add_entry(&index, root, None, "C:\\", true, 0).unwrap();
        assert!(add_entry(&index, root, Some(top), "neg", false, -1).is_err());
        assert!(
            index
                .test_execute(
                    "INSERT INTO scans (root_id, started_at, status) VALUES (?1, 0, 'bogus')",
                    rusqlite::params![root]
                )
                .is_err()
        );
        assert!(
            index
                .test_execute("INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes) VALUES (1, 0, 1, -1)", &[])
                .is_err()
        );
    }

    #[test]
    fn strict_tables_reject_wrong_types() {
        let index = Index::open_in_memory().unwrap();
        add_volume(&index, 1);
        assert!(
            index
                .test_execute("INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, 'x', 'not a number')", &[])
                .is_err()
        );
    }

    #[test]
    fn integer_conversions_guard_the_range() {
        assert_eq!(to_sql_integer(5).unwrap(), 5);
        assert!(to_sql_integer(u64::MAX).is_err());
        assert_eq!(from_sql_integer(7).unwrap(), 7);
        assert!(from_sql_integer(-1).is_err());
    }

    #[test]
    fn scopes_are_unique_per_volume_but_may_repeat_across_volumes() {
        let index = Index::open_in_memory().unwrap();
        add_volume(&index, 1);
        add_volume(&index, 2);
        let insert = |volume: i64, scope: &str| {
            index.test_execute(
                "INSERT INTO roots (volume_id, relative_path, added_at) VALUES (?1, ?2, 0)",
                rusqlite::params![volume, scope],
            )
        };
        insert(1, "Users").unwrap();
        assert!(insert(1, "Users").is_err());
        insert(2, "Users").unwrap();
    }

    #[test]
    fn volume_constraints_reject_invalid_values() {
        let index = Index::open_in_memory().unwrap();
        let insert = |sql: &str| index.test_execute(sql, &[]);
        let base = "INSERT INTO volumes (strong_id, confidence, first_seen_at, last_seen_at";
        insert(&format!("{base}) VALUES ('guid-1', 'strong', 0, 0)")).unwrap();
        // the strong id is unique, but several volumes may have none
        assert!(insert(&format!("{base}) VALUES ('guid-1', 'strong', 0, 0)")).is_err());
        insert(&format!("{base}) VALUES (NULL, 'weak', 0, 0)")).unwrap();
        insert(&format!("{base}) VALUES (NULL, 'weak', 0, 0)")).unwrap();
        // closed value sets
        assert!(insert(&format!("{base}) VALUES (NULL, 'certain', 0, 0)")).is_err());
        assert!(
            insert(&format!(
                "{base}, media) VALUES (NULL, 'weak', 0, 0, 'tape')"
            ))
            .is_err()
        );
        assert!(
            insert(&format!(
                "{base}, scan_policy) VALUES (NULL, 'weak', 0, 0, 'always')"
            ))
            .is_err()
        );
        assert!(
            insert(&format!(
                "{base}, index_generation) VALUES (NULL, 'weak', 0, 0, -1)"
            ))
            .is_err()
        );
    }

    #[test]
    fn deleting_a_volume_removes_its_roots_entries_and_samples() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "");
        add_entry(&index, root, None, "", true, 0).unwrap();
        index
            .test_execute(
                "INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes) VALUES (1, 0, 10, 5)",
                &[],
            )
            .unwrap();
        index
            .test_execute("DELETE FROM volumes WHERE id = 1", &[])
            .unwrap();
        for table in ["roots", "entries", "volume_samples"] {
            let count: i64 = index
                .connection()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
    }

    #[test]
    fn migrating_a_v1_database_keeps_the_index_as_legacy_volumes() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate_with(&mut connection, &MIGRATIONS[..1]).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 1);

        connection
            .execute_batch(
                r"
            INSERT INTO roots (id, path, added_at) VALUES (1, 'C:\Users', 100), (2, '/mnt/usb/', 200);
            INSERT INTO scans (id, root_id, started_at, status) VALUES (10, 1, 0, 'completed'), (20, 2, 0, 'completed');
            INSERT INTO entries (id, root_id, parent_id, name, is_dir, size) VALUES
                (1, 1, NULL, 'C:\Users', 1, 0), (2, 1, 1, 'kotla', 1, 0), (3, 1, 2, 'a.txt', 0, 5),
                (4, 2, NULL, '/mnt/usb/', 1, 0), (5, 2, 4, 'b.bin', 0, 9);
            INSERT INTO changes (scan_id, kind, path, is_dir, old_size, new_size) VALUES
                (10, 'added', 'C:\Users\kotla\a.txt', 0, NULL, 5),
                (10, 'removed', 'C:\Users', 1, 3, NULL),
                (20, 'modified', '/mnt/usb/dir/b.bin', 0, 1, 9);
            INSERT INTO volume_samples (captured_at, mount_point, total_bytes, available_bytes) VALUES (0, 'C:\', 10, 5);
            ",
            )
            .unwrap();

        migrate_with(&mut connection, MIGRATIONS).unwrap();

        assert_eq!(current_version(&connection).unwrap(), LATEST_VERSION);
        let keys_on: bool = connection
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert!(
            keys_on,
            "foreign keys must be restored after a rebuilding migration"
        );

        let one = |sql: &str| -> i64 { connection.query_row(sql, [], |row| row.get(0)).unwrap() };
        let text =
            |sql: &str| -> String { connection.query_row(sql, [], |row| row.get(0)).unwrap() };
        // nothing was lost by dropping the old roots table
        assert_eq!(one("SELECT COUNT(*) FROM entries"), 5);
        assert_eq!(one("SELECT COUNT(*) FROM scans"), 2);
        assert_eq!(one("SELECT COUNT(*) FROM changes"), 3);
        // each v1 root became a legacy, offline, never-scanned volume with the same id
        assert_eq!(
            one(
                "SELECT COUNT(*) FROM volumes WHERE confidence = 'legacy' AND online = 0 AND scan_policy = 'never'"
            ),
            2
        );
        assert_eq!(
            text("SELECT last_mount_point FROM volumes WHERE id = 1"),
            r"C:\Users"
        );
        assert_eq!(
            text("SELECT last_mount_point FROM volumes WHERE id = 2"),
            "/mnt/usb/"
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM roots WHERE volume_id = id AND relative_path = ''"),
            2
        );
        // root rows now store the scope; other rows keep their names
        assert_eq!(text("SELECT name FROM entries WHERE id = 1"), "");
        assert_eq!(text("SELECT name FROM entries WHERE id = 4"), "");
        assert_eq!(text("SELECT name FROM entries WHERE id = 2"), "kotla");
        // change paths became volume-relative with '/' separators
        let mut paths: Vec<String> = connection
            .prepare("SELECT path FROM changes ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(paths.remove(0), "kotla/a.txt");
        assert_eq!(paths.remove(0), "");
        assert_eq!(paths.remove(0), "dir/b.bin");
        // volume_samples was rebuilt and is keyed by volume
        assert_eq!(one("SELECT COUNT(*) FROM volume_samples"), 0);
        assert_eq!(one("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    }

    #[test]
    fn a_migration_that_leaves_foreign_key_violations_is_rejected() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        let bad = [Migration::rebuilding(
            "CREATE TABLE p (id INTEGER PRIMARY KEY);
             CREATE TABLE c (id INTEGER PRIMARY KEY, p INTEGER REFERENCES p(id));
             INSERT INTO c (id, p) VALUES (1, 99);",
        )];
        assert!(migrate_with(&mut connection, &bad).is_err());
        assert_eq!(current_version(&connection).unwrap(), 0);
        let keys_on: bool = connection
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert!(keys_on);
    }

    #[test]
    fn the_read_connection_cannot_write() {
        let index = Index::open_in_memory().unwrap();
        let error = index
            .connection()
            .execute(
                "INSERT INTO volumes (confidence, first_seen_at, last_seen_at) VALUES ('weak', 0, 0)",
                [],
            )
            .unwrap_err();
        assert!(
            matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ReadOnly)
            ),
            "{error:?}"
        );
    }

    #[test]
    fn writes_go_through_the_writer_thread_and_are_visible_to_the_reader() {
        let index = Index::open_in_memory().unwrap();
        let caller = std::thread::current().id();
        let writer_thread = index
            .writer()
            .call(|_| Ok(std::thread::current().id()))
            .unwrap();
        assert_ne!(caller, writer_thread);

        add_volume(&index, 1);
        index.record_volume_sample(VolumeId(1), 100, 40).unwrap();
        let samples = index.volume_samples(VolumeId(1), 10).unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(
            (samples[0].total_bytes, samples[0].available_bytes),
            (100, 40)
        );
    }

    #[test]
    fn a_reader_sees_the_previous_state_until_the_writer_commits() {
        let index = Index::open_in_memory().unwrap();
        let count = |index: &Index| -> i64 {
            index
                .connection()
                .query_row("SELECT COUNT(*) FROM volumes", [], |row| row.get(0))
                .unwrap()
        };
        let mut seen_while_open = None;
        index
            .writer()
            .call_with_events(
                |connection, emit| {
                    let transaction = connection.transaction()?;
                    transaction.execute(
                        "INSERT INTO volumes (confidence, first_seen_at, last_seen_at)
                         VALUES ('weak', 0, 0)",
                        [],
                    )?;
                    // Delivery is synchronous: the transaction stays open while the reader looks.
                    emit(());
                    transaction.commit()?;
                    Ok(())
                },
                |()| seen_while_open = Some(count(&index)),
            )
            .unwrap();
        assert_eq!(seen_while_open, Some(0), "uncommitted rows are invisible");
        assert_eq!(count(&index), 1, "the commit is visible to the next read");
    }

    #[test]
    fn a_rolled_back_write_leaves_no_trace_for_the_reader() {
        let index = Index::open_in_memory().unwrap();
        let result = index.writer().call::<(), _>(|connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "INSERT INTO volumes (confidence, first_seen_at, last_seen_at) VALUES ('weak', 0, 0)",
                [],
            )?;
            Err(Error::Cancelled)
        });
        assert!(matches!(result, Err(Error::Cancelled)));
        let count: i64 = index
            .connection()
            .query_row("SELECT COUNT(*) FROM volumes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_throw_away_index_removes_its_private_directory_when_dropped() {
        let index = Index::open_in_memory().unwrap();
        let scratch = index
            .staging_dir()
            .parent()
            .expect("the staging directory lives inside the scratch directory")
            .to_path_buf();
        // Stage-like leftovers inside it must go too.
        std::fs::create_dir_all(index.staging_dir()).unwrap();
        std::fs::write(index.staging_dir().join("leftover.sqlite"), b"x").unwrap();
        assert!(scratch.join("index.db").exists());

        drop(index);

        assert!(!scratch.exists(), "{scratch:?} must be removed");
    }

    #[test]
    fn throw_away_indexes_are_independent() {
        let first = Index::open_in_memory().unwrap();
        let second = Index::open_in_memory().unwrap();
        add_volume(&first, 1);
        let count = |index: &Index| -> i64 {
            index
                .connection()
                .query_row("SELECT COUNT(*) FROM volumes", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!((count(&first), count(&second)), (1, 0));
        assert_ne!(first.staging_dir(), second.staging_dir());
    }

    #[test]
    fn an_index_can_move_to_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Index>();
        let index = Index::open_in_memory().unwrap();
        add_volume(&index, 1);
        let count = std::thread::spawn(move || {
            index
                .connection()
                .query_row("SELECT COUNT(*) FROM volumes", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        })
        .join()
        .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_session_shares_the_state_of_its_index_and_sees_its_writes() {
        let index = Index::open_in_memory().unwrap();
        let session = index.session().unwrap();
        assert!(index.shares_state_with(&session));
        assert!(session.shares_state_with(&index));
        let other = Index::open_in_memory().unwrap();
        assert!(!index.shares_state_with(&other));

        // Each side reads what the other committed, through its own read connection.
        add_volume(&index, 1);
        session.record_volume_sample(VolumeId(1), 100, 40).unwrap();
        let count = |index: &Index| -> i64 {
            index
                .connection()
                .query_row("SELECT COUNT(*) FROM volume_samples", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!((count(&index), count(&session)), (1, 1));
    }

    #[test]
    fn a_session_works_on_another_thread_while_the_index_stays_here() {
        let index = Index::open_in_memory().unwrap();
        let session = index.session().unwrap();
        let volumes = std::thread::spawn(move || {
            session
                .insert_volume(
                    &crate::volume::VolumeSnapshot::new("/m/a").with_strong_id("a"),
                    crate::volume::Confidence::Strong,
                )
                .unwrap();
            session.volumes().unwrap().len()
        })
        .join()
        .unwrap();
        assert_eq!(volumes, 1);
        assert_eq!(index.volumes().unwrap().len(), 1);
    }

    #[test]
    fn the_scratch_directory_outlives_every_session_and_goes_with_the_last_one() {
        for first_to_go in ["index", "session"] {
            let index = Index::open_in_memory().unwrap();
            let session = index.session().unwrap();
            let second_session = session.session().unwrap();
            let scratch = index.staging_dir().parent().unwrap().to_path_buf();
            std::fs::create_dir_all(index.staging_dir()).unwrap();
            std::fs::write(index.staging_dir().join("leftover.sqlite"), b"x").unwrap();

            // Whichever of the first two goes first, the third still holds the directory.
            match first_to_go {
                "index" => {
                    drop(index);
                    drop(session);
                }
                _ => {
                    drop(session);
                    drop(index);
                }
            }
            // Somebody still holds the directory: it is there, and the database still answers.
            assert!(scratch.join("index.db").exists(), "{first_to_go}");
            assert_eq!(second_session.volumes().unwrap().len(), 0);

            drop(second_session);
            assert!(
                !scratch.exists(),
                "{first_to_go}: {scratch:?} must be removed"
            );
        }
    }

    #[test]
    fn sessions_of_a_file_index_do_not_remove_anything() {
        let temp = TempDir::new("session-file");
        let index = Index::open(temp.0.join("index.db")).unwrap();
        let session = index.session().unwrap();
        drop(index);
        drop(session);
        assert!(temp.0.join("index.db").exists());
    }

    // ---- the process lock and the startup recovery (A3.5b, A3.5c) ----

    fn file_index(temp: &TempDir) -> Result<Index> {
        Index::open_with_staging_dir(temp.0.join("index.db"), temp.0.join("staging"))
    }

    #[test]
    fn a_second_index_over_the_same_database_is_refused_until_the_first_is_gone() {
        let temp = TempDir::new("lock-index");
        let first = file_index(&temp).unwrap();

        let error = file_index(&temp).unwrap_err();
        assert!(
            matches!(&error, Error::AlreadyRunning { lock_path } if lock_path.ends_with("index.db.lock")),
            "{error:?}"
        );
        // Another database is none of its business.
        Index::open(temp.0.join("other.db")).unwrap();

        drop(first);
        file_index(&temp).unwrap();
    }

    #[test]
    fn sessions_keep_the_lock_after_their_index_is_gone() {
        let temp = TempDir::new("lock-session");
        let index = file_index(&temp).unwrap();
        let session = index.session().unwrap();
        drop(index);
        assert!(matches!(
            file_index(&temp),
            Err(Error::AlreadyRunning { .. })
        ));
        drop(session);
        file_index(&temp).unwrap();
    }

    #[test]
    fn throw_away_indexes_take_no_lock() {
        let first = Index::open_in_memory().unwrap();
        let second = Index::open_in_memory().unwrap();
        drop((first, second));
    }

    #[test]
    fn a_refused_second_instance_does_not_migrate_or_recover_anything() {
        // Not migrated yet: an older database held by someone else stays at its version.
        let temp = TempDir::new("lock-before-migration");
        let database = temp.0.join("index.db");
        {
            let mut connection = Connection::open(&database).unwrap();
            migrations::migrate_with(&mut connection, &migrations::MIGRATIONS[..4]).unwrap();
        }
        let held = ProcessLock::acquire(&database).unwrap();
        assert!(matches!(
            Index::open(&database),
            Err(Error::AlreadyRunning { .. })
        ));
        let connection = Connection::open(&database).unwrap();
        assert_eq!(migrations::current_version(&connection).unwrap(), 4);
        drop((connection, held));

        // A running scan and a stage of a live instance survive a second instance's attempt.
        let temp = TempDir::new("lock-before-recovery");
        let live = file_index(&temp).unwrap();
        live.test_batch(
            "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
             INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
             INSERT INTO scans (id, root_id, started_at) VALUES (1, 1, 5);",
        )
        .unwrap();
        std::fs::create_dir_all(temp.0.join("staging")).unwrap();
        let stage = temp.0.join("staging").join("scan-1-2-3.sqlite");
        std::fs::write(&stage, b"x").unwrap();

        assert!(matches!(
            file_index(&temp),
            Err(Error::AlreadyRunning { .. })
        ));

        let status: String = live
            .connection()
            .query_row("SELECT status FROM scans WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(status, "running");
        assert!(stage.exists());
    }

    #[test]
    fn starting_deletes_only_stage_files_of_ours() {
        let temp = TempDir::new("recovery-files");
        let staging = temp.0.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let ours = [
            "scan-1-123-456.sqlite",
            "scan-1-123-456.sqlite-journal",
            "scan-1-123-456.sqlite-wal",
            "scan-1-123-456.sqlite-shm",
        ];
        let foreign = [
            "notes.txt",
            "scan-x-1-2.sqlite",
            "scan-1-2.sqlite",
            "scan-1-2-3-4.sqlite",
            "scan-1-2-3.sqlite.bak",
            "Scan-1-2-3.sqlite",
            "scan--2-3.sqlite",
        ];
        for name in ours.iter().chain(&foreign) {
            std::fs::write(staging.join(name), b"x").unwrap();
        }
        // Even a directory with a stage's name is not ours to delete.
        std::fs::create_dir_all(staging.join("scan-9-9-9.sqlite")).unwrap();
        std::fs::write(staging.join("scan-9-9-9.sqlite").join("inner"), b"x").unwrap();

        drop(file_index(&temp).unwrap());

        for name in ours {
            assert!(!staging.join(name).exists(), "{name} must be gone");
        }
        for name in foreign {
            assert!(staging.join(name).exists(), "{name} must stay");
        }
        assert!(staging.join("scan-9-9-9.sqlite").join("inner").exists());
    }

    #[test]
    fn starting_fails_the_running_scans_of_every_volume_and_nothing_else() {
        let temp = TempDir::new("recovery-scans");
        let first = file_index(&temp).unwrap();
        first
            .test_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0), (2, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0), (2, 2, '', 0);
                 INSERT INTO scans (id, root_id, started_at) VALUES (1, 1, 5), (2, 2, 6);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status) VALUES (3, 1, 1, 2, 'completed'), (4, 2, 1, 2, 'cancelled');
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, interrupt_reason) VALUES (5, 1, 1, 2, 'interrupted', 'device_lost');",
            )
            .unwrap();
        drop(first);

        let second = file_index(&temp).unwrap();

        let rows: Vec<(i64, String, bool)> = second
            .connection()
            .prepare("SELECT id, status, finished_at IS NOT NULL FROM scans ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let expected: Vec<(i64, String, bool)> = [
            (1, "failed"),
            (2, "failed"),
            (3, "completed"),
            (4, "cancelled"),
            (5, "interrupted"),
        ]
        .iter()
        .map(|(id, status)| (*id, (*status).to_string(), true))
        .collect();
        assert_eq!(rows, expected);
    }

    #[test]
    fn sessions_recover_nothing() {
        let temp = TempDir::new("recovery-session");
        let index = file_index(&temp).unwrap();
        index
            .test_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                 INSERT INTO scans (id, root_id, started_at) VALUES (1, 1, 5);",
            )
            .unwrap();
        std::fs::create_dir_all(temp.0.join("staging")).unwrap();
        let stage = temp.0.join("staging").join("scan-1-2-3.sqlite");
        std::fs::write(&stage, b"x").unwrap();

        let session = index.session().unwrap();

        let status: String = session
            .connection()
            .query_row("SELECT status FROM scans WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            status, "running",
            "a live scan of this instance is not stale"
        );
        assert!(stage.exists());
    }
}
