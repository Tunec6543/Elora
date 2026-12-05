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
