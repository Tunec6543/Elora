//! The SQLite index: schema, migrations and the connection owner.
//!
//! [`Index`] owns exactly one `rusqlite::Connection`. It is `Send` but not
//! `Sync`: give it to one thread (or one actor that serializes commands).
//! Other threads that need data send requests to that owner instead of opening
//! their own connections.
//!
//! The database location is chosen by the application layer (for Tauri, the
//! app data directory). By default staging is placed in a sibling `staging`
//! directory; applications can provide an explicit staging path.

mod interrupt;
mod migrations;
pub(crate) mod queries;
mod sample;
mod staging;
mod volumes;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

use crate::fs::{Fs, RealFs};
use crate::scan_workers::{AbandonLedger, abandon_cap};
use crate::{Error, Result};

pub use migrations::LATEST_VERSION;
pub use queries::{Change, ChangeKind, LargeFile};
pub(crate) use sample::Sampled;
pub use sample::{SAMPLE_SIZE, SampleCheck};
pub use staging::{
    CompletedStage, StageMetadata, StageReader, StageStore, StagedChild, StagedChildKind,
    StagedDirectory,
};
pub use volumes::{RootInfo, VolumeSample};

#[derive(Debug)]
pub struct Index {
    connection: Connection,
    fs: Arc<dyn Fs>,
    /// Scan workers left behind in hung OS calls (see `scan_workers`).
    abandoned: Arc<AbandonLedger>,
    /// Staging storage is colocated with the application-selected index directory.
    staging_dir: PathBuf,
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
        let connection = Connection::open(path)?;
        Self::init(connection, true, staging_dir.as_ref().to_path_buf())
    }

    /// In-memory database, for tests and tooling.
    pub fn open_in_memory() -> Result<Self> {
        let staging_dir =
            std::env::temp_dir().join(format!("elora-memory-staging-{}", std::process::id()));
        Self::init(Connection::open_in_memory()?, false, staging_dir)
    }

    fn init(mut connection: Connection, file_backed: bool, staging_dir: PathBuf) -> Result<Self> {
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        if file_backed {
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
        }
        migrations::migrate(&mut connection)?;
        Ok(Self {
            connection,
            fs: Arc::new(RealFs),
            abandoned: AbandonLedger::new(abandon_cap()),
            staging_dir,
        })
    }

    /// Threads left behind by earlier scans that are still blocked in OS calls (stuck workers and
    /// stuck probe threads). They are bounded by [`abandon_cap`]; scans that could exceed the limit
    /// are refused until some of them exit.
    pub fn abandoned_workers(&self) -> usize {
        self.abandoned.live()
    }

    /// Lowers or raises the cap of abandoned workers (tests use small caps).
    #[cfg(test)]
    pub(crate) fn set_max_abandoned_workers(&self, cap: usize) {
        self.abandoned.set_cap(cap);
    }

    pub(crate) fn abandon_ledger(&self) -> &Arc<AbandonLedger> {
        &self.abandoned
    }

    pub(crate) fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    pub fn schema_version(&self) -> Result<u32> {
        migrations::current_version(&self.connection)
    }

    /// Access for the modules of this crate. Not exposed publicly: all queries
    /// live behind typed methods so the schema stays an implementation detail.
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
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
            .connection()
            .execute(
                "INSERT OR IGNORE INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (?1, 'weak', 0, 0)",
                [id],
            )
            .unwrap();
    }

    /// A root (scan scope) inside volume 1, which is created on demand.
    fn add_root(index: &Index, scope: &str) -> i64 {
        add_volume(index, 1);
        index
            .connection()
            .execute(
                "INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, ?1, 0)",
                [scope],
            )
            .unwrap();
        index.connection().last_insert_rowid()
    }

    fn add_entry(
        index: &Index,
        root: i64,
        parent: Option<i64>,
        name: &str,
        is_dir: bool,
        size: i64,
    ) -> rusqlite::Result<i64> {
        index.connection().execute(
            "INSERT INTO entries (root_id, parent_id, name, is_dir, size) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![root, parent, name, is_dir, size],
        )?;
        Ok(index.connection().last_insert_rowid())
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
        index
            .connection()
            .execute(
                "INSERT INTO scans (root_id, started_at) VALUES (?1, 0)",
                [root],
            )
            .unwrap();
        let scan = index.connection().last_insert_rowid();
        index
            .connection()
            .execute(
                "INSERT INTO changes (scan_id, kind, path, is_dir) VALUES (?1, 'added', 'C:\\a.txt', 0)",
                [scan],
            )
            .unwrap();

        index
            .connection()
            .execute("DELETE FROM roots WHERE id = ?1", [root])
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
            .connection()
            .execute("DELETE FROM entries WHERE id = ?1", [dir])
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
                .connection()
                .execute(
                    "INSERT INTO scans (root_id, started_at, status) VALUES (?1, 0, 'bogus')",
                    [root]
                )
                .is_err()
        );
        assert!(
            index
                .connection()
                .execute("INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes) VALUES (1, 0, 1, -1)", [])
                .is_err()
        );
    }

    #[test]
    fn strict_tables_reject_wrong_types() {
        let index = Index::open_in_memory().unwrap();
        add_volume(&index, 1);
        assert!(
            index
                .connection()
                .execute("INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, 'x', 'not a number')", [])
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
            index.connection().execute(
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
        let insert = |sql: &str| index.connection().execute(sql, []);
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
            .connection()
            .execute(
                "INSERT INTO volume_samples (volume_id, captured_at, total_bytes, available_bytes) VALUES (1, 0, 10, 5)",
                [],
            )
            .unwrap();
        index
            .connection()
            .execute("DELETE FROM volumes WHERE id = 1", [])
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
}
