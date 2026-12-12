//! What an index does when it starts (A3.5c).
//!
//! Runs only after the process lock is held (so no other instance can be using the database or
//! its staging directory) and after the migrations, and never for sessions or throw-away
//! indexes. A scan is all-or-nothing, so recovery never replays a stage; the next scan redoes it.
//!
//! 1. Every scan still marked `running` belonged to a process that is gone: it becomes `failed`.
//! 2. Stage files left in the staging directory by earlier processes, kept stages included, are
//!    deleted, but only files that are ours by name (see `staging::is_stage_file_name`): the
//!    directory may be shared with other things, and nothing else is touched. A file that cannot
//!    be deleted (for example held open by an antivirus scanner) is left for the next start.

use std::path::Path;

use rusqlite::Connection;

use super::staging::is_stage_file_name;
use super::unix_now;
use crate::Result;

pub(crate) fn recover_after_crash(connection: &Connection, staging_dir: &Path) -> Result<()> {
    connection.execute(
        "UPDATE scans SET status = 'failed', finished_at = ?1 WHERE status = 'running'",
        [unix_now()],
    )?;
    remove_stage_files(staging_dir);
    Ok(())
}

fn remove_stage_files(staging_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(staging_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(is_stage_file_name);
        // Regular files only: never follow a link, never touch a directory.
        let regular = entry.file_type().is_ok_and(|kind| kind.is_file());
        if ours && regular {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
