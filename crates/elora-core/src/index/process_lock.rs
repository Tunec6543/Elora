//! Single-instance lock of an index database (A3.5b).
//!
//! `<database>.lock` is locked with the operating system's file lock (`File::try_lock`: `flock` on
//! Linux, `LockFileEx` on Windows) for as long as the index and its sessions live. The system
//! releases it when the process ends, however it ends, so a crash never leaves a lock behind; a
//! lock file that is merely lying there does not block anything. The process id written into it
//! is for people only.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

#[derive(Debug)]
pub(crate) struct ProcessLock {
    /// Held open: dropping it releases the lock.
    _file: File,
}

impl ProcessLock {
    /// Takes the lock of `database`. Fails with `Error::AlreadyRunning` if another instance (in
    /// this process or another) holds it, and with an I/O error, never silently, if the file
    /// cannot be locked at all (for example on a filesystem without lock support).
    pub(crate) fn acquire(database: &Path) -> Result<Self> {
        let mut name = database.as_os_str().to_os_string();
        name.push(".lock");
        let path = PathBuf::from(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| Error::io(&path, error))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::AlreadyRunning { lock_path: path }),
            Err(TryLockError::Error(error)) => return Err(Error::io(&path, error)),
        }
        // Best effort: it only tells a person who looks inside who holds the lock.
        let mut writer = &file;
        let _ = file.set_len(0);
        let _ = write!(writer, "{}", std::process::id());
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn a_second_lock_of_the_same_database_is_refused_until_the_first_is_dropped() {
        let temp = TempDir::new("lock");
        let database = temp.path("index.db");
        let first = ProcessLock::acquire(&database).unwrap();
        assert!(temp.path("index.db.lock").exists());

        let error = ProcessLock::acquire(&database).unwrap_err();
        assert!(
            matches!(&error, Error::AlreadyRunning { lock_path } if lock_path.ends_with("index.db.lock")),
            "{error:?}"
        );

        drop(first);
        ProcessLock::acquire(&database).unwrap();
    }

    #[test]
    fn other_databases_do_not_interfere_and_a_leftover_lock_file_blocks_nothing() {
        let temp = TempDir::new("lock-other");
        let _first = ProcessLock::acquire(&temp.path("one.db")).unwrap();
        let _second = ProcessLock::acquire(&temp.path("two.db")).unwrap();
        // A lock file nobody holds (a crashed instance's) is simply taken over.
        std::fs::write(temp.path("old.db.lock"), b"99999").unwrap();
        ProcessLock::acquire(&temp.path("old.db")).unwrap();
        let text = std::fs::read_to_string(temp.path("old.db.lock")).unwrap();
        assert_eq!(text, std::process::id().to_string());
    }

    #[test]
    fn a_lock_that_cannot_be_created_is_an_error_not_a_free_pass() {
        let temp = TempDir::new("lock-missing");
        let error = ProcessLock::acquire(&temp.path("no-such-dir").join("index.db")).unwrap_err();
        assert!(matches!(error, Error::Io { .. }), "{error:?}");
    }
}
