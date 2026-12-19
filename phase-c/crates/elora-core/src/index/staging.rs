//! Per-scan SQLite staging storage (Phase A3.1).
//!
//! A stage is deliberately independent from the main index database. It lives in the
//! application-data staging directory, never beside the scanned files. A stage is
//! consumable only after its completion marker has been committed.
//!
//! The schema has no secondary indexes. Directory and child order is retained with
//! explicit ordinal values. Names and relative paths use the same lossy UTF-8
//! representation as the current index writer (`to_string_lossy`), so replay does
//! not introduce a different filename policy from the existing scanner.

use std::fs::OpenOptions;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::index::{from_sql_integer, to_sql_integer, unix_now};
use crate::{Error, Result};

const STAGE_SCHEMA_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageMetadata {
    pub scan_id: i64,
    pub root_id: i64,
    pub volume_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedChildKind {
    File {
        size: Option<u64>,
        modified: Option<i64>,
    },
    Directory {
        token: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedChild {
    pub name: String,
    pub kind: StagedChildKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedDirectory {
    /// Scanner-local identifier. Directory children refer to their listing by token.
    pub token: u64,
    /// Path relative to the scanned root, with `/` separators. Empty for the root.
    pub relative_path: String,
    pub read_error: Option<String>,
    pub entry_errors: u64,
    pub fault_lost: bool,
    pub fault_suspects: u32,
    pub children: Vec<StagedChild>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletedStage {
    pub metadata: StageMetadata,
    pub directories: Vec<StagedDirectory>,
}

/// Writer for one scan's private staging database.
#[derive(Debug)]
pub struct StageStore {
    path: PathBuf,
    connection: Connection,
    metadata: StageMetadata,
    completed: bool,
}

/// The file name of a stage: `scan-<scan id>-<process id>-<nanoseconds>.sqlite`.
fn stage_file_name(scan_id: i64, process_id: u32, stamp: u128) -> String {
    format!("scan-{scan_id}-{process_id}-{stamp}.sqlite")
}

/// Whether `name` is the name of one of our stage files or of a file SQLite keeps next to one
/// (`-journal`, `-wal`, `-shm`). Strict on purpose: it is what decides which files the startup
/// recovery may delete from a staging directory that an application may share with other things.
pub(crate) fn is_stage_file_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("scan-") else {
        return false;
    };
    let stem = ["", "-journal", "-wal", "-shm"]
        .iter()
        .find_map(|suffix| rest.strip_suffix(&format!(".sqlite{suffix}")));
    let Some(stem) = stem else {
        return false;
    };
    let mut fields = stem.split('-');
    let mut numeric = || {
        fields.next().is_some_and(|field| {
            !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit())
        })
    };
    // scan id, process id, nanoseconds, and nothing more.
    numeric() && numeric() && numeric() && fields.next().is_none()
}

/// Whether `error` says that the stage cannot grow: its size limit (`max_page_count`) was reached
/// or the disk is full.
pub(crate) fn is_stage_full(error: &Error) -> bool {
    match error {
        Error::Database(rusqlite::Error::SqliteFailure(failure, _)) => {
            failure.code == rusqlite::ErrorCode::DiskFull
        }
        Error::Io { source, .. } => source.kind() == std::io::ErrorKind::StorageFull,
        _ => false,
    }
}

/// Owns a stage for the duration of one scan and removes its files when the scan is over.
///
/// The stage is deleted when the guard is dropped, whatever the way out (error, cancellation,
/// device loss, panic), with two deliberate exceptions: [`StageGuard::finish`] deletes it right
/// after the apply transaction committed, and [`StageGuard::retain`] keeps a *completed* stage
/// whose apply failed for a reason that does not say the stage is worthless (a database or I/O
/// failure). Retained stages are left to the startup sweep (A3.5); nothing replays them yet.
///
/// Field order matters: the store (and with it the SQLite connection) is dropped before the files
/// are removed, because Windows refuses to delete a file that is still open.
#[derive(Debug)]
pub(crate) struct StageGuard {
    store: StageStore,
    files: StageFiles,
}

#[derive(Debug)]
struct StageFiles {
    path: PathBuf,
    keep: bool,
}

impl Drop for StageFiles {
    fn drop(&mut self) {
        if !self.keep {
            remove_stage_files(&self.path);
        }
    }
}

impl StageGuard {
    pub(crate) fn new(store: StageStore) -> Self {
        let path = store.path().to_path_buf();
        Self {
            store,
            files: StageFiles { path, keep: false },
        }
    }

    /// Keeps the stage files when the guard is dropped.
    pub(crate) fn retain(&mut self) {
        self.files.keep = true;
    }

    /// Closes the stage and removes its files now. Call only after its data has been committed.
    pub(crate) fn finish(self) {
        let Self { store, files } = self;
        drop(store);
        drop(files);
    }
}

impl std::ops::Deref for StageGuard {
    type Target = StageStore;

    fn deref(&self) -> &StageStore {
        &self.store
    }
}

impl std::ops::DerefMut for StageGuard {
    fn deref_mut(&mut self) -> &mut StageStore {
        &mut self.store
    }
}

/// Best effort: a stage file that cannot be removed now is removed by the startup sweep.
fn remove_stage_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(sidecar));
    }
}

/// Read-only, directory-at-a-time view of a completed stage.
#[derive(Debug)]
pub struct StageReader {
    connection: Connection,
    metadata: StageMetadata,
    last_rowid: i64,
}

impl StageStore {
    /// Creates a new stage in `<app_data>/staging` (the supplied path is that directory).
    /// The file is created exclusively, so an existing stage is never overwritten.
    pub fn create(staging_dir: impl AsRef<Path>, metadata: StageMetadata) -> Result<Self> {
        if metadata.scan_id <= 0 || metadata.root_id <= 0 || metadata.volume_id <= 0 {
            return Err(Error::System(
                "staging metadata IDs must be positive".into(),
            ));
        }

        let staging_dir = staging_dir.as_ref();
        std::fs::create_dir_all(staging_dir).map_err(|error| Error::io(staging_dir, error))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let file_name = stage_file_name(metadata.scan_id, std::process::id(), stamp);
        let path = staging_dir.join(file_name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| Error::io(&path, error))?;

        let connection = match Connection::open(&path) {
            Ok(connection) => connection,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(Error::from(error));
            }
        };
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.execute_batch(
            "CREATE TABLE stage_meta (
                singleton          INTEGER NOT NULL CHECK (singleton = 1),
                schema_version     INTEGER NOT NULL,
                scan_id            INTEGER NOT NULL,
                root_id            INTEGER NOT NULL,
                volume_id          INTEGER NOT NULL,
                created_at         INTEGER NOT NULL,
                completed_at       INTEGER
             ) STRICT;
             CREATE TABLE stage_dirs (
                token              INTEGER NOT NULL,
                relative_path      TEXT NOT NULL,
                read_error         TEXT,
                entry_errors       INTEGER NOT NULL CHECK (entry_errors >= 0),
                fault_lost         INTEGER NOT NULL CHECK (fault_lost IN (0, 1)),
                fault_suspects     INTEGER NOT NULL CHECK (fault_suspects >= 0)
             ) STRICT;
             CREATE TABLE stage_children (
                parent_token       INTEGER NOT NULL,
                ordinal            INTEGER NOT NULL CHECK (ordinal >= 0),
                name               TEXT NOT NULL,
                kind               TEXT NOT NULL CHECK (kind IN ('file', 'directory')),
                size               INTEGER,
                modified           INTEGER,
                child_token        INTEGER,
                CHECK (size IS NULL OR size >= 0),
                CHECK (
                    (kind = 'file' AND child_token IS NULL)
                    OR (kind = 'directory' AND child_token IS NOT NULL
                        AND size IS NULL AND modified IS NULL)
                )
             ) STRICT;",
        )?;
        connection.execute(
            "INSERT INTO stage_meta
             (singleton, schema_version, scan_id, root_id, volume_id, created_at, completed_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, NULL)",
            params![
                STAGE_SCHEMA_VERSION,
                metadata.scan_id,
                metadata.root_id,
                metadata.volume_id,
                unix_now()
            ],
        )?;

        Ok(Self {
            path,
            connection,
            metadata,
            completed: false,
        })
    }

    /// Limits the stage to `cap_bytes` (rounded down to whole pages, never below what it already
    /// uses). Growing past it fails with SQLite's "database or disk is full", which
    /// [`is_stage_full`] recognizes.
    pub(crate) fn limit_size(&self, cap_bytes: u64) -> Result<()> {
        let page_size: i64 = self
            .connection
            .query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let used_pages: i64 = self
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let cap_pages = i64::try_from(cap_bytes / u64::try_from(page_size.max(1)).unwrap_or(1))
            .unwrap_or(i64::MAX)
            .max(used_pages);
        self.connection
            .query_row(&format!("PRAGMA max_page_count = {cap_pages}"), [], |row| {
                row.get::<_, i64>(0)
            })?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn metadata(&self) -> StageMetadata {
        self.metadata
    }

    pub fn is_completed(&self) -> bool {
        self.completed
    }

    /// Closes and removes this stage file. Call only after its data has been applied.
    pub fn remove(self) -> Result<()> {
        let path = self.path.clone();
        drop(self);
        std::fs::remove_file(&path).map_err(|error| Error::io(&path, error))
    }

    /// Appends one complete directory listing. Each call is atomic within the stage DB.
    pub fn append_directory(&mut self, directory: &StagedDirectory) -> Result<()> {
        if self.completed {
            return Err(Error::System(
                "cannot append to a completed staging database".into(),
            ));
        }
        validate_relative_path(&directory.relative_path)?;
        let token = to_sql_integer(directory.token)?;
        let entry_errors = to_sql_integer(directory.entry_errors)?;

        let transaction = self.connection.transaction()?;
        let duplicate: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM stage_dirs WHERE token = ?1)",
            [token],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(Error::System(format!(
                "duplicate staging directory token {}",
                directory.token
            )));
        }
        transaction.execute(
            "INSERT INTO stage_dirs
             (token, relative_path, read_error, entry_errors, fault_lost, fault_suspects)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                token,
                &directory.relative_path,
                directory.read_error.as_deref(),
                entry_errors,
                directory.fault_lost,
                i64::from(directory.fault_suspects)
            ],
        )?;

        {
            let mut insert = transaction.prepare(
                "INSERT INTO stage_children
                 (parent_token, ordinal, name, kind, size, modified, child_token)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (ordinal, child) in directory.children.iter().enumerate() {
                let ordinal = i64::try_from(ordinal)
                    .map_err(|_| Error::System("too many children in one directory".into()))?;
                match &child.kind {
                    StagedChildKind::File { size, modified } => {
                        insert.execute(params![
                            token,
                            ordinal,
                            &child.name,
                            "file",
                            (*size).map(to_sql_integer).transpose()?,
                            *modified,
                            Option::<i64>::None
                        ])?;
                    }
                    StagedChildKind::Directory { token: child_token } => {
                        insert.execute(params![
                            token,
                            ordinal,
                            &child.name,
                            "directory",
                            Option::<i64>::None,
                            Option::<i64>::None,
                            to_sql_integer(*child_token)?
                        ])?;
                    }
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Commits the completion marker. Until this succeeds, readers must reject the stage.
    pub fn complete(&mut self) -> Result<()> {
        if self.completed {
            return Ok(());
        }
        let has_root: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM stage_dirs WHERE token = 0 AND relative_path = '')",
            [],
            |row| row.get(0),
        )?;
        if !has_root {
            return Err(Error::System(
                "cannot complete a stage without its root directory listing".into(),
            ));
        }
        let has_missing_child_listing: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM stage_children AS child
                LEFT JOIN stage_dirs AS directory ON directory.token = child.child_token
                WHERE child.kind = 'directory' AND directory.token IS NULL
             )",
            [],
            |row| row.get(0),
        )?;
        if has_missing_child_listing {
            return Err(Error::System(
                "cannot complete a stage with missing child directory listings".into(),
            ));
        }
        let changed = self.connection.execute(
            "UPDATE stage_meta SET completed_at = ?1
             WHERE singleton = 1 AND completed_at IS NULL",
            [unix_now()],
        )?;
        if changed != 1 {
            return Err(Error::System(
                "staging completion marker is missing or invalid".into(),
            ));
        }
        self.completed = true;
        Ok(())
    }

    /// Opens a stage read-only and refuses it unless its completion marker is committed.
    pub fn open_completed(path: impl AsRef<Path>) -> Result<StageReader> {
        StageReader::open(path)
    }

    /// Convenience helper for tests and small stages. Production replay should use
    /// `open_completed` and consume one directory at a time.
    pub fn read_completed(path: impl AsRef<Path>) -> Result<CompletedStage> {
        let mut reader = Self::open_completed(path)?;
        let metadata = reader.metadata();
        let mut directories = Vec::new();
        while let Some(directory) = reader.next_directory()? {
            directories.push(directory);
        }
        Ok(CompletedStage {
            metadata,
            directories,
        })
    }
}

impl StageReader {
    fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        let metadata_rows: i64 = connection.query_row(
            "SELECT COUNT(*) FROM stage_meta WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        if metadata_rows != 1 {
            return Err(Error::System(
                "staging database must contain exactly one metadata row".into(),
            ));
        }

        let metadata = connection.query_row(
            "SELECT schema_version, scan_id, root_id, volume_id, completed_at
             FROM stage_meta WHERE singleton = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            },
        )?;
        if metadata.0 != STAGE_SCHEMA_VERSION {
            return Err(Error::System(format!(
                "unsupported staging schema version {}",
                metadata.0
            )));
        }
        if metadata.4.is_none() {
            return Err(Error::System(
                "incomplete staging database cannot be replayed".into(),
            ));
        }

        Ok(Self {
            connection,
            metadata: StageMetadata {
                scan_id: metadata.1,
                root_id: metadata.2,
                volume_id: metadata.3,
            },
            last_rowid: 0,
        })
    }

    pub fn metadata(&self) -> StageMetadata {
        self.metadata
    }

    /// Reads the next directory listing in the order it was staged.
    pub fn next_directory(&mut self) -> Result<Option<StagedDirectory>> {
        let row = self
            .connection
            .query_row(
                "SELECT rowid, token, relative_path, read_error, entry_errors,
                        fault_lost, fault_suspects
                 FROM stage_dirs WHERE rowid > ?1 ORDER BY rowid LIMIT 1",
                [self.last_rowid],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, bool>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            rowid,
            token,
            relative_path,
            read_error,
            entry_errors,
            fault_lost,
            fault_suspects,
        )) = row
        else {
            return Ok(None);
        };
        self.last_rowid = rowid;
        validate_relative_path(&relative_path)?;

        let mut children = Vec::new();
        let mut child_statement = self.connection.prepare(
            "SELECT name, kind, size, modified, child_token
             FROM stage_children WHERE parent_token = ?1 ORDER BY ordinal",
        )?;
        let child_rows = child_statement.query_map([token], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?;
        for child in child_rows {
            let (name, kind, size, modified, child_token) = child?;
            let kind = match kind.as_str() {
                "file" => StagedChildKind::File {
                    size: size.map(from_sql_integer).transpose()?,
                    modified,
                },
                "directory" => StagedChildKind::Directory {
                    token: from_sql_integer(child_token.ok_or_else(|| {
                        Error::System("staged directory child has no token".into())
                    })?)?,
                },
                other => {
                    return Err(Error::System(format!(
                        "unknown staged child kind '{other}'"
                    )));
                }
            };
            children.push(StagedChild { name, kind });
        }

        Ok(Some(StagedDirectory {
            token: from_sql_integer(token)?,
            relative_path,
            read_error,
            entry_errors: from_sql_integer(entry_errors)?,
            fault_lost,
            fault_suspects: u32::try_from(fault_suspects)
                .map_err(|_| Error::System("invalid staged fault count".into()))?,
            children,
        }))
    }
}

fn validate_relative_path(path: &str) -> Result<()> {
    let candidate = Path::new(path);
    if candidate.is_absolute()
        || candidate.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(Error::System(
            "staged directory path must be relative to the scan root".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "elora-stage-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn metadata() -> StageMetadata {
        StageMetadata {
            scan_id: 7,
            root_id: 3,
            volume_id: 2,
        }
    }

    fn sample_directory() -> StagedDirectory {
        StagedDirectory {
            token: 0,
            relative_path: String::new(),
            read_error: None,
            entry_errors: 1,
            fault_lost: false,
            fault_suspects: 2,
            children: vec![
                StagedChild {
                    name: "file.bin".into(),
                    kind: StagedChildKind::File {
                        size: Some(1234),
                        modified: Some(1_700_000_000),
                    },
                },
                StagedChild {
                    name: "subdir".into(),
                    kind: StagedChildKind::Directory { token: 1 },
                },
                StagedChild {
                    name: "unreadable.dat".into(),
                    kind: StagedChildKind::File {
                        size: None,
                        modified: None,
                    },
                },
            ],
        }
    }

    fn sample_child_directory() -> StagedDirectory {
        StagedDirectory {
            token: 1,
            relative_path: "subdir".into(),
            read_error: None,
            entry_errors: 0,
            fault_lost: false,
            fault_suspects: 0,
            children: Vec::new(),
        }
    }

    #[test]
    fn creates_stage_in_the_requested_directory_without_main_database_access() {
        let temp = TempDir::new();
        let stage = StageStore::create(&temp.0, metadata()).unwrap();
        assert_eq!(stage.metadata(), metadata());
        assert!(stage.path().starts_with(&temp.0));
        assert!(stage.path().exists());
        assert!(!stage.is_completed());
        let tables: i64 = stage
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'stage_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 3);
        let indexes: i64 = stage
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(indexes, 0);
    }

    #[test]
    fn writes_and_reads_staged_directory_and_children() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        stage.append_directory(&sample_directory()).unwrap();
        let mut child_directory = sample_child_directory();
        child_directory.read_error = Some("permission denied".into());
        stage.append_directory(&child_directory).unwrap();
        stage.complete().unwrap();
        let loaded = StageStore::read_completed(stage.path()).unwrap();
        assert_eq!(loaded.metadata, metadata());
        let mut expected_child = sample_child_directory();
        expected_child.read_error = Some("permission denied".into());
        assert_eq!(loaded.directories, vec![sample_directory(), expected_child]);
    }

    #[test]
    fn incomplete_stage_is_rejected() {
        let temp = TempDir::new();
        let stage = StageStore::create(&temp.0, metadata()).unwrap();
        assert!(StageStore::read_completed(stage.path()).is_err());
    }

    #[test]
    fn stage_cannot_complete_without_the_root_listing() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        assert!(stage.complete().is_err());
        assert!(!stage.is_completed());
        assert!(StageStore::read_completed(stage.path()).is_err());
    }

    #[test]
    fn stage_cannot_complete_when_a_child_directory_listing_is_missing() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        let mut root = sample_directory();
        root.children.retain(|child| child.name != "subdir");
        root.children.push(StagedChild {
            name: "missing".into(),
            kind: StagedChildKind::Directory { token: 99 },
        });
        stage.append_directory(&root).unwrap();
        assert!(stage.complete().is_err());
        assert!(!stage.is_completed());
    }

    #[test]
    fn completed_stage_cannot_be_modified() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        stage.append_directory(&sample_directory()).unwrap();
        stage.append_directory(&sample_child_directory()).unwrap();
        stage.complete().unwrap();
        assert!(stage.append_directory(&sample_directory()).is_err());
        assert!(stage.is_completed());
    }

    #[test]
    fn completed_stage_can_be_reopened_after_writer_is_dropped() {
        let temp = TempDir::new();
        let path = {
            let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
            stage.append_directory(&sample_directory()).unwrap();
            stage.append_directory(&sample_child_directory()).unwrap();
            stage.complete().unwrap();
            stage.path().to_path_buf()
        };
        let loaded = StageStore::read_completed(path).unwrap();
        assert_eq!(
            loaded.directories,
            vec![sample_directory(), sample_child_directory()]
        );
    }

    #[test]
    fn completed_stage_reader_streams_directories_in_append_order() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        stage.append_directory(&sample_directory()).unwrap();
        stage.append_directory(&sample_child_directory()).unwrap();
        stage.complete().unwrap();

        let mut reader = StageStore::open_completed(stage.path()).unwrap();
        assert_eq!(reader.metadata(), metadata());
        let root = reader.next_directory().unwrap().unwrap();
        assert_eq!(root.token, 0);
        assert_eq!(root.relative_path, "");
        let child = reader.next_directory().unwrap().unwrap();
        assert_eq!(child.token, 1);
        assert_eq!(child.relative_path, "subdir");
        assert!(reader.next_directory().unwrap().is_none());
    }

    #[test]
    fn rejects_parent_traversal_paths() {
        let temp = TempDir::new();
        let mut stage = StageStore::create(&temp.0, metadata()).unwrap();
        let mut directory = sample_directory();
        directory.relative_path = "../outside".into();
        assert!(stage.append_directory(&directory).is_err());
    }

    fn files_in(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn an_abandoned_guard_removes_an_incomplete_stage() {
        let temp = TempDir::new();
        {
            let mut guard = StageGuard::new(StageStore::create(&temp.0, metadata()).unwrap());
            guard.append_directory(&sample_directory()).unwrap();
            assert_eq!(files_in(&temp.0).len(), 1);
        }
        assert!(files_in(&temp.0).is_empty());
    }

    #[test]
    fn finish_removes_a_completed_stage() {
        let temp = TempDir::new();
        let mut guard = StageGuard::new(StageStore::create(&temp.0, metadata()).unwrap());
        guard.append_directory(&root_directory()).unwrap();
        guard.complete().unwrap();
        assert_eq!(files_in(&temp.0).len(), 1);
        guard.finish();
        assert!(files_in(&temp.0).is_empty());
    }

    #[test]
    fn a_retained_stage_survives_the_guard_and_stays_readable() {
        let temp = TempDir::new();
        let path = {
            let mut guard = StageGuard::new(StageStore::create(&temp.0, metadata()).unwrap());
            guard.append_directory(&root_directory()).unwrap();
            guard.complete().unwrap();
            guard.retain();
            guard.path().to_path_buf()
        };
        assert!(path.exists());
        assert_eq!(
            StageStore::read_completed(&path).unwrap().directories.len(),
            1
        );
    }

    #[test]
    fn the_guard_also_removes_journal_files_next_to_the_stage() {
        let temp = TempDir::new();
        let guard = StageGuard::new(StageStore::create(&temp.0, metadata()).unwrap());
        let mut sidecar = guard.path().as_os_str().to_os_string();
        sidecar.push("-journal");
        std::fs::write(&sidecar, b"x").unwrap();
        drop(guard);
        assert!(files_in(&temp.0).is_empty());
    }

    fn root_directory() -> StagedDirectory {
        StagedDirectory {
            token: 0,
            relative_path: String::new(),
            read_error: None,
            entry_errors: 0,
            fault_lost: false,
            fault_suspects: 0,
            children: Vec::new(),
        }
    }

    #[test]
    fn only_our_own_file_names_are_recognized() {
        for name in [
            "scan-1-2-3.sqlite",
            "scan-10-4242-1700000000000000000.sqlite",
            "scan-1-2-3.sqlite-journal",
            "scan-1-2-3.sqlite-wal",
            "scan-1-2-3.sqlite-shm",
        ] {
            assert!(is_stage_file_name(name), "{name}");
        }
        for name in [
            "",
            "scan-",
            "scan-1-2-3",
            "scan-1-2-3.sqlite.bak",
            "scan-1-2.sqlite",
            "scan-1-2-3-4.sqlite",
            "scan--2-3.sqlite",
            "scan-a-2-3.sqlite",
            "scan-1-2-3.SQLITE",
            "Scan-1-2-3.sqlite",
            "xscan-1-2-3.sqlite",
            "scan-1-2-3.sqlite-journal2",
            "index.db",
        ] {
            assert!(!is_stage_file_name(name), "{name:?}");
        }
        // What the store really creates is recognized.
        let temp = TempDir::new();
        let store = StageStore::create(&temp.0, metadata()).unwrap();
        let name = store
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(is_stage_file_name(&name), "{name}");
    }

    #[test]
    fn a_full_stage_is_recognized_by_its_error() {
        let disk_full = Error::Database(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        ));
        assert!(is_stage_full(&disk_full));
        let storage_full = Error::io("x", std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert!(is_stage_full(&storage_full));
        assert!(!is_stage_full(&Error::Cancelled));
        assert!(!is_stage_full(&Error::io(
            "x",
            std::io::Error::from(std::io::ErrorKind::PermissionDenied)
        )));
        let busy = Error::Database(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        ));
        assert!(!is_stage_full(&busy));
    }

    #[test]
    fn the_size_limit_stops_a_stage_that_grows_past_it_and_not_before() {
        let temp = TempDir::new();
        let mut store = StageStore::create(&temp.0, metadata()).unwrap();
        store.limit_size(64 * 1024).unwrap();
        let mut failure = None;
        for token in 0..2000_u64 {
            let children = (0..20)
                .map(|n| StagedChild {
                    name: format!("file_{token:05}_{n:02}.dat"),
                    kind: StagedChildKind::File {
                        size: Some(n),
                        modified: Some(0),
                    },
                })
                .collect();
            let directory = StagedDirectory {
                token,
                relative_path: format!("d{token}"),
                read_error: None,
                entry_errors: 0,
                fault_lost: false,
                fault_suspects: 0,
                children,
            };
            if let Err(error) = store.append_directory(&directory) {
                failure = Some((token, error));
                break;
            }
        }
        let (token, error) = failure.expect("2000 directories do not fit in 64 KiB");
        assert!(is_stage_full(&error), "{error:?}");
        assert!(token > 0, "the first directories fit");
        let size = std::fs::metadata(store.path()).unwrap().len();
        assert!(size <= 64 * 1024, "the file stays within the limit: {size}");
    }
}
