//! The SQLite index: schema, migrations and the connection owner.
//!
//! [`Index`] owns exactly one `rusqlite::Connection`. It is `Send` but not
//! `Sync`: give it to one thread (or one actor that serializes commands).
//! Other threads that need data send requests to that owner instead of opening
//! their own connections.
//!
//! The database location is chosen by the application layer (for Tauri, the
//! app data directory); the core does not guess paths.

mod migrations;
pub(crate) mod queries;

use std::path::Path;

use rusqlite::Connection;

use crate::{Error, Result};

pub use migrations::LATEST_VERSION;
pub use queries::{Change, ChangeKind, LargeFile};

#[derive(Debug)]
pub struct Index {
    connection: Connection,
}

impl Index {
    /// Opens (creating if needed) the database file and migrates it to the latest schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let connection = Connection::open(path)?;
        Self::init(connection, true)
    }

    /// In-memory database, for tests and tooling.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, false)
    }

    fn init(mut connection: Connection, file_backed: bool) -> Result<Self> {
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
        Ok(Self { connection })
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
}

/// Current time as Unix seconds.
pub(crate) fn unix_now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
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
    use super::migrations::{migrate_with, current_version};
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

    fn add_root(index: &Index, path: &str) -> i64 {
        index
            .connection()
            .execute("INSERT INTO roots (path, added_at) VALUES (?1, 0)", [path])
            .unwrap();
        index.connection().last_insert_rowid()
    }

    fn add_entry(index: &Index, root: i64, parent: Option<i64>, name: &str, is_dir: bool, size: i64) -> rusqlite::Result<i64> {
        index.connection().execute(
            "INSERT INTO entries (root_id, parent_id, name, is_dir, size) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![root, parent, name, is_dir, size],
        )?;
        Ok(index.connection().last_insert_rowid())
    }

    #[test]
    fn fresh_database_is_at_the_latest_version_with_all_tables() {
        let index = Index::open_in_memory().unwrap();
        assert_eq!(index.schema_version().unwrap(), LATEST_VERSION);
        assert_eq!(
            table_names(&index),
            ["changes", "entries", "roots", "scans", "volume_samples"]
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
            "CREATE TABLE a (id INTEGER PRIMARY KEY);",
            "CREATE TABLE b (id INTEGER PRIMARY KEY); THIS IS NOT SQL;",
        ];
        assert!(migrate_with(&mut connection, &migrations).is_err());
        assert_eq!(current_version(&connection).unwrap(), 1);
        let has_b: i64 = connection
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'b'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(has_b, 0, "partial migration must be rolled back");
    }

    #[test]
    fn migrations_apply_only_the_missing_steps() {
        let mut connection = Connection::open_in_memory().unwrap();
        migrate_with(&mut connection, &["CREATE TABLE a (id INTEGER);"]).unwrap();
        migrate_with(
            &mut connection,
            &["CREATE TABLE a (id INTEGER);", "CREATE TABLE b (id INTEGER);"],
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
            .execute("INSERT INTO scans (root_id, started_at) VALUES (?1, 0)", [root])
            .unwrap();
        let scan = index.connection().last_insert_rowid();
        index
            .connection()
            .execute(
                "INSERT INTO changes (scan_id, kind, path, is_dir) VALUES (?1, 'added', 'C:\\a.txt', 0)",
                [scan],
            )
            .unwrap();

        index.connection().execute("DELETE FROM roots WHERE id = ?1", [root]).unwrap();

        for table in ["entries", "scans", "changes"] {
            let count: i64 = index
                .connection()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))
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
        index.connection().execute("DELETE FROM entries WHERE id = ?1", [dir]).unwrap();
        let count: i64 = index
            .connection()
            .query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn names_are_unique_within_a_directory_and_roots_have_one_top_row() {
        let index = Index::open_in_memory().unwrap();
        let root = add_root(&index, "C:\\");
        let top = add_entry(&index, root, None, "C:\\", true, 0).unwrap();
        add_entry(&index, root, Some(top), "same", false, 1).unwrap();
        assert!(add_entry(&index, root, Some(top), "same", false, 2).is_err());
        assert!(add_entry(&index, root, None, "C:\\", true, 0).is_err());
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
                .execute("INSERT INTO scans (root_id, started_at, status) VALUES (?1, 0, 'bogus')", [root])
                .is_err()
        );
        assert!(
            index
                .connection()
                .execute("INSERT INTO volume_samples (captured_at, mount_point, total_bytes, available_bytes) VALUES (0, 'C:', 1, -1)", [])
                .is_err()
        );
    }

    #[test]
    fn strict_tables_reject_wrong_types() {
        let index = Index::open_in_memory().unwrap();
        assert!(
            index
                .connection()
                .execute("INSERT INTO roots (path, added_at) VALUES ('C:\\', 'not a number')", [])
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
}
