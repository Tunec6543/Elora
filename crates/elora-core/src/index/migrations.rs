//! Schema migrations driven by `PRAGMA user_version`.
//!
//! Rules:
//! - Never edit a released migration. Add a new file and append it to `MIGRATIONS`.
//! - Each migration runs in its own transaction together with the version bump,
//!   so a failure leaves the database at the previous version.

use rusqlite::Connection;

use crate::{Error, Result};

/// Ordered list. Index `i` migrates the schema from version `i` to `i + 1`.
pub(super) const MIGRATIONS: &[&str] = &[include_str!("migrations/0001_init.sql")];

/// The schema version this build produces.
pub const LATEST_VERSION: u32 = MIGRATIONS.len() as u32;

pub(super) fn current_version(connection: &Connection) -> Result<u32> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(u32::try_from(version).unwrap_or(0))
}

pub(super) fn migrate(connection: &mut Connection) -> Result<()> {
    migrate_with(connection, MIGRATIONS)
}

pub(super) fn migrate_with(connection: &mut Connection, migrations: &[&str]) -> Result<()> {
    let supported = migrations.len() as u32;
    let found = current_version(connection)?;
    if found > supported {
        return Err(Error::DatabaseTooNew { found, supported });
    }

    for (index, sql) in migrations.iter().enumerate().skip(found as usize) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(sql)?;
        // PRAGMA does not accept bound parameters; the value is our own integer.
        transaction.execute_batch(&format!("PRAGMA user_version = {}", index + 1))?;
        transaction.commit()?;
    }
    Ok(())
}
