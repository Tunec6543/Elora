//! Schema migrations driven by `PRAGMA user_version`.
//!
//! Rules:
//! - Never edit a released migration. Add a new file and append it to `MIGRATIONS`.
//! - Each migration runs in its own transaction together with the version bump,
//!   so a failure leaves the database at the previous version.
//! - A migration that rebuilds a table other tables point to is marked
//!   `rebuilding`: foreign keys are switched off around it (SQLite ignores that
//!   pragma inside a transaction), and `foreign_key_check` must come back clean
//!   before the transaction commits.

use rusqlite::Connection;

use crate::{Error, Result};

#[derive(Clone, Copy, Debug)]
pub(super) struct Migration {
    sql: &'static str,
    foreign_keys_off: bool,
}

impl Migration {
    pub(super) const fn new(sql: &'static str) -> Self {
        Self {
            sql,
            foreign_keys_off: false,
        }
    }

    /// For migrations that drop and recreate tables referenced by foreign keys.
    pub(super) const fn rebuilding(sql: &'static str) -> Self {
        Self {
            sql,
            foreign_keys_off: true,
        }
    }
}

/// Ordered list. Index `i` migrates the schema from version `i` to `i + 1`.
pub(super) const MIGRATIONS: &[Migration] = &[
    Migration::new(include_str!("migrations/0001_init.sql")),
    Migration::rebuilding(include_str!("migrations/0002_volumes.sql")),
    Migration::rebuilding(include_str!("migrations/0003_scan_interrupted.sql")),
    Migration::rebuilding(include_str!("migrations/0004_scan_lease_reasons.sql")),
    Migration::rebuilding(include_str!("migrations/0005_scan_index_changed.sql")),
    Migration::rebuilding(include_str!("migrations/0006_scan_staging_full.sql")),
];

/// The schema version this build produces.
pub const LATEST_VERSION: u32 = MIGRATIONS.len() as u32;

pub(super) fn current_version(connection: &Connection) -> Result<u32> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(u32::try_from(version).unwrap_or(0))
}

pub(super) fn migrate(connection: &mut Connection) -> Result<()> {
    migrate_with(connection, MIGRATIONS)
}

pub(super) fn migrate_with(connection: &mut Connection, migrations: &[Migration]) -> Result<()> {
    let supported = migrations.len() as u32;
    let found = current_version(connection)?;
    if found > supported {
        return Err(Error::DatabaseTooNew { found, supported });
    }

    for (index, migration) in migrations.iter().enumerate().skip(found as usize) {
        let keys_were_on: bool =
            connection.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        if migration.foreign_keys_off && keys_were_on {
            connection.pragma_update(None, "foreign_keys", false)?;
        }
        let result = apply(connection, migration, index + 1);
        if migration.foreign_keys_off && keys_were_on {
            connection.pragma_update(None, "foreign_keys", true)?;
        }
        result?;
    }
    Ok(())
}

fn apply(connection: &mut Connection, migration: &Migration, version: usize) -> Result<()> {
    let transaction = connection.transaction()?;
    transaction.execute_batch(migration.sql)?;
    if migration.foreign_keys_off {
        let violations: i64 =
            transaction.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        if violations > 0 {
            return Err(Error::System(format!(
                "migration to version {version} left {violations} foreign key violation(s)"
            )));
        }
    }
    // PRAGMA does not accept bound parameters; the value is our own integer.
    transaction.execute_batch(&format!("PRAGMA user_version = {version}"))?;
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(connection: &Connection, sql: &str) -> i64 {
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn migration_3_rebuilds_scans_keeping_rows_and_links() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate_with(&mut connection, &MIGRATIONS[..2]).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 2);
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count, total_bytes, skipped_dirs)
                     VALUES (1, 1, 10, 11, 'completed', 3, 300, 2);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status) VALUES (2, 1, 20, 21, 'failed');
                 INSERT INTO scans (id, root_id, started_at, finished_at, status) VALUES (3, 1, 30, 31, 'cancelled');
                 INSERT INTO scans (id, root_id, started_at) VALUES (4, 1, 40);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, last_seen_scan) VALUES (1, 1, NULL, '', 1, 1);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, size, last_seen_scan) VALUES (2, 1, 1, 'a', 0, 5, 1);
                 INSERT INTO changes (scan_id, kind, path, is_dir, new_size) VALUES (1, 'added', 'a', 0, 5);",
            )
            .unwrap();

        migrate_with(&mut connection, &MIGRATIONS[..3]).unwrap();

        assert_eq!(current_version(&connection).unwrap(), 3);
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
            0
        );
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM scans"), 4);
        let row: (i64, i64, i64, String, i64, i64, i64, Option<String>) = connection
            .query_row(
                "SELECT id, root_id, started_at, status, file_count, total_bytes, skipped_dirs, interrupt_reason
                 FROM scans WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?,
                        row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, (1, 1, 10, "completed".to_string(), 3, 300, 2, None));
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM scans WHERE interrupt_reason IS NOT NULL"
            ),
            0
        );
        assert_eq!(
            count(&connection, "SELECT finished_at FROM scans WHERE id = 3"),
            31
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM scans WHERE id = 4 AND finished_at IS NULL AND status = 'running'"
            ),
            1
        );
        // Rows that point to scans survived the rebuild, and the links still work.
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM entries WHERE last_seen_scan = 1"
            ),
            2
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM changes WHERE scan_id = 1"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'scans_root_time'"
            ),
            1
        );
        connection
            .execute("DELETE FROM scans WHERE id = 1", [])
            .unwrap();
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM changes"),
            0,
            "ON DELETE CASCADE still works"
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM entries WHERE last_seen_scan IS NOT NULL"
            ),
            0,
            "ON DELETE SET NULL still works"
        );
    }

    #[test]
    fn scans_check_ties_the_interrupt_reason_to_the_interrupted_status() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate(&mut connection).unwrap();
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);",
            )
            .unwrap();
        let insert = |status: &str, reason: Option<&str>| {
            connection.execute(
                "INSERT INTO scans (root_id, started_at, status, interrupt_reason) VALUES (1, 0, ?1, ?2)",
                rusqlite::params![status, reason],
            )
        };

        assert!(insert("interrupted", Some("device_lost")).is_ok());
        assert!(
            insert("interrupted", None).is_err(),
            "interrupted needs a reason"
        );
        assert!(
            insert("failed", Some("device_lost")).is_err(),
            "only interrupted scans have a reason"
        );
        assert!(insert("running", Some("device_lost")).is_err());
        assert!(
            insert("interrupted", Some("unknown_reason")).is_err(),
            "unknown reason"
        );
        assert!(insert("paused", None).is_err(), "unknown status");
        for status in ["running", "completed", "cancelled", "failed"] {
            assert!(insert(status, None).is_ok(), "{status}");
        }
    }

    #[test]
    fn migration_4_rebuilds_scans_keeping_rows_links_and_interrupted_rows() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate_with(&mut connection, &MIGRATIONS[..3]).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 3);
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count, total_bytes, skipped_dirs)
                     VALUES (1, 1, 10, 11, 'completed', 3, 300, 2);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, interrupt_reason)
                     VALUES (2, 1, 20, 21, 'interrupted', 'device_lost');
                 INSERT INTO scans (id, root_id, started_at) VALUES (3, 1, 30);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, last_seen_scan) VALUES (1, 1, NULL, '', 1, 1);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, size, last_seen_scan) VALUES (2, 1, 1, 'a', 0, 5, 1);
                 INSERT INTO changes (scan_id, kind, path, is_dir, new_size) VALUES (1, 'added', 'a', 0, 5);",
            )
            .unwrap();

        migrate_with(&mut connection, &MIGRATIONS[..4]).unwrap();

        assert_eq!(current_version(&connection).unwrap(), 4);
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
            0
        );
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM scans"), 3);
        let completed: (i64, i64, i64, i64, Option<String>) = connection
            .query_row(
                "SELECT file_count, total_bytes, skipped_dirs, finished_at, interrupt_reason FROM scans WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .unwrap();
        assert_eq!(completed, (3, 300, 2, 11, None));
        let interrupted: (String, Option<String>) = connection
            .query_row(
                "SELECT status, interrupt_reason FROM scans WHERE id = 2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            interrupted,
            ("interrupted".to_string(), Some("device_lost".to_string()))
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM scans WHERE id = 3 AND status = 'running' AND finished_at IS NULL"
            ),
            1
        );
        // Rows that point to scans survived the rebuild, and the links still work.
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM entries WHERE last_seen_scan = 1"
            ),
            2
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM changes WHERE scan_id = 1"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'scans_root_time'"
            ),
            1
        );
        connection
            .execute("DELETE FROM scans WHERE id = 1", [])
            .unwrap();
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM changes"),
            0,
            "ON DELETE CASCADE still works"
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM entries WHERE last_seen_scan IS NOT NULL"
            ),
            0,
            "ON DELETE SET NULL still works"
        );
    }

    #[test]
    fn scans_check_accepts_the_three_reasons_and_rejects_the_rest() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate(&mut connection).unwrap();
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);",
            )
            .unwrap();
        let insert = |status: &str, reason: Option<&str>| {
            connection.execute(
                "INSERT INTO scans (root_id, started_at, status, interrupt_reason) VALUES (1, 0, ?1, ?2)",
                rusqlite::params![status, reason],
            )
        };

        for reason in ["device_lost", "lease_stale", "identity_changed"] {
            assert!(insert("interrupted", Some(reason)).is_ok(), "{reason}");
        }
        assert!(
            insert("interrupted", None).is_err(),
            "interrupted needs a reason"
        );
        assert!(
            insert("interrupted", Some("unknown_reason")).is_err(),
            "unknown reason"
        );
        assert!(
            insert("interrupted", Some("lease-stale")).is_err(),
            "unknown spelling"
        );
        for status in ["running", "completed", "cancelled", "failed"] {
            assert!(
                insert(status, Some("lease_stale")).is_err(),
                "{status} cannot have a reason"
            );
            assert!(insert(status, None).is_ok(), "{status}");
        }
    }

    #[test]
    fn migration_5_accepts_the_new_reason_and_keeps_rows_links_and_the_index() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate_with(&mut connection, &MIGRATIONS[..4]).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 4);
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count)
                     VALUES (1, 1, 10, 11, 'completed', 3);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, interrupt_reason)
                     VALUES (2, 1, 20, 21, 'interrupted', 'identity_changed');
                 INSERT INTO scans (id, root_id, started_at) VALUES (3, 1, 30);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, last_seen_scan) VALUES (1, 1, NULL, '', 1, 1);
                 INSERT INTO changes (scan_id, kind, path, is_dir, new_size) VALUES (1, 'added', 'a', 0, 5);",
            )
            .unwrap();
        // Before the migration the new reason is refused.
        assert!(
            connection
                .execute(
                    "UPDATE scans SET status = 'interrupted', interrupt_reason = 'index_changed' WHERE id = 3",
                    [],
                )
                .is_err()
        );

        migrate_with(&mut connection, &MIGRATIONS[..5]).unwrap();

        assert_eq!(current_version(&connection).unwrap(), 5);
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
            0
        );
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM scans"), 3);
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM scans WHERE id = 2 AND interrupt_reason = 'identity_changed'"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM changes WHERE scan_id = 1"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'scans_root_time'"
            ),
            1
        );
        connection
            .execute(
                "UPDATE scans SET status = 'interrupted', interrupt_reason = 'index_changed' WHERE id = 3",
                [],
            )
            .unwrap();
        // The rules around the reason still hold.
        assert!(
            connection
                .execute(
                    "UPDATE scans SET interrupt_reason = 'bogus' WHERE id = 3",
                    []
                )
                .is_err()
        );
        assert!(
            connection
                .execute("UPDATE scans SET status = 'completed' WHERE id = 3", [])
                .is_err(),
            "a reason is set exactly when the scan is interrupted"
        );
    }

    #[test]
    fn migration_6_accepts_staging_full_and_keeps_rows_links_and_the_index() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        migrate_with(&mut connection, &MIGRATIONS[..5]).unwrap();
        connection
            .execute_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (id, volume_id, relative_path, added_at) VALUES (1, 1, '', 0);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, file_count)
                     VALUES (1, 1, 10, 11, 'completed', 3);
                 INSERT INTO scans (id, root_id, started_at, finished_at, status, interrupt_reason)
                     VALUES (2, 1, 20, 21, 'interrupted', 'index_changed');
                 INSERT INTO scans (id, root_id, started_at) VALUES (3, 1, 30);
                 INSERT INTO entries (id, root_id, parent_id, name, is_dir, last_seen_scan) VALUES (1, 1, NULL, '', 1, 1);
                 INSERT INTO changes (scan_id, kind, path, is_dir, new_size) VALUES (1, 'added', 'a', 0, 5);",
            )
            .unwrap();
        assert!(
            connection
                .execute(
                    "UPDATE scans SET status = 'interrupted', interrupt_reason = 'staging_full' WHERE id = 3",
                    [],
                )
                .is_err(),
            "refused before the migration"
        );

        migrate(&mut connection).unwrap();

        assert_eq!(current_version(&connection).unwrap(), 6);
        assert_eq!(LATEST_VERSION, 6);
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
            0
        );
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM scans"), 3);
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM scans WHERE id = 2 AND interrupt_reason = 'index_changed'"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM changes WHERE scan_id = 1"
            ),
            1
        );
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'scans_root_time'"
            ),
            1
        );
        connection
            .execute(
                "UPDATE scans SET status = 'interrupted', interrupt_reason = 'staging_full' WHERE id = 3",
                [],
            )
            .unwrap();
        assert!(
            connection
                .execute(
                    "UPDATE scans SET interrupt_reason = 'bogus' WHERE id = 3",
                    []
                )
                .is_err()
        );
        assert!(
            connection
                .execute("UPDATE scans SET status = 'completed' WHERE id = 3", [])
                .is_err(),
            "a reason is set exactly when the scan is interrupted"
        );
    }
}
