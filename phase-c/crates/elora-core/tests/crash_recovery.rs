//! Real process death (A4b-1).
//!
//! The test binary runs itself again as a child process (`child_scenario`, selected by an
//! environment variable). The child scans a real directory tree and ends itself with
//! `std::process::exit` at a chosen point: no destructors run, the operating system closes
//! everything, exactly as if the process had been killed (and, unlike `abort`, Windows shows no
//! crash dialog). The parent then opens the same database again and checks what survived.
//!
//! Kill points: inside the lease guard (the stage is incomplete); at the first progress report of
//! the apply (the stage is complete and the write transaction is open, because the apply waits
//! for each report); and at a later report (several directories already replayed into the open
//! transaction). Only the public API is used.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use elora_core::Error;
use elora_core::index::{Index, StageStore};
use elora_core::lease_guard::{LeaseVerdict, ScanGuard, UncheckedLease};
use elora_core::progress::{CancelToken, NoProgress, ProgressSink};
use elora_core::scan::{ScanOptions, ScanProgress, ScanSummary};
use elora_core::volume::probe::VolumeProbe;
use elora_core::volume::registry::{VolumeLease, VolumeRegistry};
use elora_core::volume::{MediaClass, VolumeSnapshot};
use rusqlite::Connection;

/// Helpers. They live in a `#[cfg(test)]` module, as in the library, where the workspace's
/// `unwrap`/`expect` lints do not apply.
#[cfg(test)]
mod support {
    use super::*;

    /// Exit code of a child that was ended at its kill point.
    pub const KILLED: i32 = 87;
    /// Exit code of a child that found the database locked by another instance.
    pub const LOCKED: i32 = 42;
    /// Exit code of a child that ran to the end without reaching its kill point.
    pub const SURVIVED: i32 = 3;

    pub const SCENARIO: &str = "ELORA_CRASH_SCENARIO";
    pub const TREE: &str = "ELORA_CRASH_TREE";
    pub const DATABASE: &str = "ELORA_CRASH_DATABASE";
    pub const STAGING: &str = "ELORA_CRASH_STAGING";

    // ---- a volume made of one directory ----

    pub struct TreeProbe(pub PathBuf);

    impl VolumeProbe for TreeProbe {
        fn snapshot(&self) -> elora_core::Result<Vec<VolumeSnapshot>> {
            Ok(vec![
                VolumeSnapshot::new(&self.0)
                    .with_strong_id("elora-crash-test-volume")
                    .with_media(MediaClass::Ssd)
                    .with_total_bytes(1 << 30),
            ])
        }
    }

    pub fn lease_for(index: &mut Index, tree: &Path) -> VolumeLease {
        let mut registry = VolumeRegistry::new(TreeProbe(tree.to_path_buf()));
        registry.refresh(index).unwrap();
        registry
            .lease_for_path(tree)
            .expect("the tree is the one volume of the probe")
            .0
    }

    pub fn scan(
        index: &mut Index,
        lease: &VolumeLease,
        options: &ScanOptions,
        progress: &dyn ProgressSink<ScanProgress>,
        guard: &dyn ScanGuard,
    ) -> elora_core::Result<ScanSummary> {
        index.scan(
            lease,
            Path::new(""),
            options,
            progress,
            &CancelToken::new(),
            guard,
        )
    }

    pub fn one_worker_reporting_every_entry() -> ScanOptions {
        ScanOptions {
            threads: 1,
            progress_interval: 1,
            ..ScanOptions::default()
        }
    }

    // ---- a scratch directory with a tree, a database and a staging directory ----

    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "elora-crash-{label}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn tree(&self) -> PathBuf {
            self.0.join("tree")
        }

        pub fn database(&self) -> PathBuf {
            self.0.join("work").join("index.db")
        }

        pub fn staging(&self) -> PathBuf {
            self.0.join("work").join("staging")
        }

        pub fn open(&self) -> elora_core::Result<Index> {
            std::fs::create_dir_all(self.0.join("work")).unwrap();
            Index::open_with_staging_dir(self.database(), self.staging())
        }

        pub fn stage_files(&self) -> Vec<PathBuf> {
            match std::fs::read_dir(self.staging()) {
                Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
                Err(_) => Vec::new(),
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn write(path: &Path, size: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; size]).unwrap();
    }

    /// Four directories with two files each: eight files.
    pub fn write_first_tree(tree: &Path) {
        for directory in 0..4 {
            write(&tree.join(format!("d{directory}/a.txt")), 10);
            write(&tree.join(format!("d{directory}/b.txt")), 20);
        }
    }

    /// Three files added (one in a new directory), one removed: ten files.
    pub fn change_tree(tree: &Path) {
        write(&tree.join("d0/new.txt"), 5);
        write(&tree.join("d4/x.txt"), 5);
        write(&tree.join("d4/y.txt"), 5);
        std::fs::remove_file(tree.join("d1/b.txt")).unwrap();
    }

    // ---- what the database holds ----

    #[derive(Debug, PartialEq, Eq)]
    pub struct Snapshot {
        pub entries: i64,
        pub changes: i64,
        pub generation: i64,
        pub completed_scans: i64,
    }

    pub fn snapshot(database: &Path) -> Snapshot {
        let connection = Connection::open(database).unwrap();
        let count = |sql: &str| -> i64 { connection.query_row(sql, [], |row| row.get(0)).unwrap() };
        Snapshot {
            entries: count("SELECT COUNT(*) FROM entries"),
            changes: count("SELECT COUNT(*) FROM changes"),
            generation: count("SELECT index_generation FROM volumes"),
            completed_scans: count("SELECT COUNT(*) FROM scans WHERE status = 'completed'"),
        }
    }

    pub fn scans_with_status(database: &Path, status: &str) -> i64 {
        Connection::open(database)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM scans WHERE status = ?1",
                [status],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn assert_database_is_sound(database: &Path) {
        let connection = Connection::open(database).unwrap();
        let integrity: String = connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let violations: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
    }

    // ---- running the child ----

    pub fn run_child(scenario: &str, scratch: &Scratch) -> ExitStatus {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "child_scenario",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SCENARIO, scenario)
            .env(TREE, scratch.tree())
            .env(DATABASE, scratch.database())
            .env(STAGING, scratch.staging())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the child process {scenario} did not finish in time");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // ---- the child ----

    pub struct KillInGuard;

    impl ScanGuard for KillInGuard {
        fn check(&self, _: &VolumeLease) -> LeaseVerdict {
            std::process::exit(KILLED);
        }
    }

    /// Scans the first tree, changes the tree, lets a child die at `scenario`'s kill point and checks
    /// what is left and that the next start recovers.
    pub fn killed_at(label: &str, scenario: &str, stage_is_complete: bool) {
        let scratch = Scratch::new(label);
        write_first_tree(&scratch.tree());
        {
            let mut index = scratch.open().unwrap();
            let lease = lease_for(&mut index, &scratch.tree());
            let summary = scan(
                &mut index,
                &lease,
                &ScanOptions::default(),
                &NoProgress,
                &UncheckedLease,
            )
            .unwrap();
            assert_eq!(summary.files, 8);
        }
        let before = snapshot(&scratch.database());
        assert_eq!(before.completed_scans, 1);
        change_tree(&scratch.tree());

        let status = run_child(scenario, &scratch);

        assert_eq!(
            status.code(),
            Some(KILLED),
            "the child must die at its kill point, not finish: {status:?}"
        );
        // The stage is what the kill point promises.
        let stages = scratch.stage_files();
        assert_eq!(stages.len(), 1, "{stages:?}");
        assert_eq!(
            StageStore::read_completed(&stages[0]).is_ok(),
            stage_is_complete,
            "{scenario}: the stage is {} on disk",
            if stage_is_complete {
                "complete"
            } else {
                "incomplete"
            }
        );
        // Nothing of the dead scan reached the index, which is a sound database.
        assert_eq!(snapshot(&scratch.database()), before);
        assert_database_is_sound(&scratch.database());

        // The next start: the operating system released the lock, recovery cleans up, the old
        // index is intact, and the scan that was lost can simply be run again.
        let mut index = scratch
            .open()
            .expect("the lock of the dead process is gone");
        assert!(scratch.stage_files().is_empty(), "the stage is swept");
        assert_eq!(scans_with_status(&scratch.database(), "running"), 0);
        assert_eq!(scans_with_status(&scratch.database(), "failed"), 1);
        assert_eq!(snapshot(&scratch.database()), before);
        assert_database_is_sound(&scratch.database());

        let lease = lease_for(&mut index, &scratch.tree());
        let summary = scan(
            &mut index,
            &lease,
            &ScanOptions::default(),
            &NoProgress,
            &UncheckedLease,
        )
        .unwrap();
        assert_eq!(summary.files, 10);
        let after = snapshot(&scratch.database());
        assert_eq!(after.generation, before.generation + 1);
        assert_eq!(after.completed_scans, 2);
        assert_database_is_sound(&scratch.database());
    }
}

use support::*;

/// Does nothing unless the parent started it with a scenario.
#[test]
fn child_scenario() {
    let Ok(scenario) = std::env::var(SCENARIO) else {
        return;
    };
    let tree = PathBuf::from(std::env::var(TREE).unwrap());
    let database = PathBuf::from(std::env::var(DATABASE).unwrap());
    let staging = PathBuf::from(std::env::var(STAGING).unwrap());
    let opened = Index::open_with_staging_dir(&database, &staging);

    match scenario.as_str() {
        "locked" => std::process::exit(match opened {
            Err(Error::AlreadyRunning { .. }) => LOCKED,
            _ => 1,
        }),
        "free" => std::process::exit(i32::from(opened.is_err())),
        _ => {}
    }

    let mut index = opened.expect("the child could not open the index");
    let lease = lease_for(&mut index, &tree);
    let options = one_worker_reporting_every_entry();
    let counter = AtomicUsize::new(0);
    match scenario.as_str() {
        "guard" => {
            let _ = scan(&mut index, &lease, &options, &NoProgress, &KillInGuard);
        }
        "apply_first" => {
            let kill = |_: ScanProgress| std::process::exit(KILLED);
            let _ = scan(&mut index, &lease, &options, &kill, &UncheckedLease);
        }
        "apply_later" => {
            let kill_at_fifth = |_: ScanProgress| {
                if counter.fetch_add(1, Ordering::SeqCst) + 1 == 5 {
                    std::process::exit(KILLED);
                }
            };
            let _ = scan(
                &mut index,
                &lease,
                &options,
                &kill_at_fifth,
                &UncheckedLease,
            );
        }
        other => panic!("unknown scenario {other}"),
    }
    // The kill point was not reached.
    std::process::exit(SURVIVED);
}

// ---- the parent ----

#[test]
fn a_process_killed_while_the_stage_is_incomplete_leaves_the_index_intact() {
    killed_at("guard", "guard", false);
}

#[test]
fn a_process_killed_with_a_complete_stage_and_an_open_transaction_leaves_the_index_intact() {
    killed_at("apply-first", "apply_first", true);
}

#[test]
fn a_process_killed_after_replaying_several_directories_leaves_the_index_intact() {
    killed_at("apply-later", "apply_later", true);
}

#[test]
fn the_lock_is_held_across_processes_and_released_with_the_index() {
    let scratch = Scratch::new("lock");
    write_first_tree(&scratch.tree());
    let index = scratch.open().unwrap();

    // Another process cannot open an index that this one holds.
    assert_eq!(run_child("locked", &scratch).code(), Some(LOCKED));

    drop(index);
    // And can as soon as it is dropped.
    assert_eq!(run_child("free", &scratch).code(), Some(0));
}
