//! Regression tests for the staging lifecycle of a scan (A3.3a).
//!
//! - The stage of a scan is removed on every way out except a successful commit followed by its
//!   own removal; a completed stage whose apply failed for a non-terminal reason is kept.
//! - The lease guard runs before the stage is completed, never inside the write transaction.
//!
//! Each test has its own database and staging directory, so the number of files left in the
//! staging directory is exact. Nothing here depends on the operating system.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::fake::{DeviceId, FakeFs, Op, Rule};
use crate::Error;
use crate::index::{Index, IndexWriter, StageStore};
use crate::lease_guard::{EpochCheck, LeaseVerdict, ScanGuard, UncheckedLease};
use crate::progress::{CancelToken, NoProgress};
use crate::scan::{ScanOptions, ScanSummary};
use crate::testutil::{TempDir, test_lease};
use crate::volume::registry::VolumeLease;

pub(super) struct Rig {
    pub(super) fs: FakeFs,
    pub(super) device: DeviceId,
    pub(super) mount: PathBuf,
    pub(super) index: Index,
    pub(super) dir: TempDir,
}

impl Rig {
    pub(super) fn new() -> Self {
        let fs = FakeFs::new();
        let device = fs.add_device();
        let mount = PathBuf::from("/m/usb");
        fs.mount(device, &mount);
        let dir = TempDir::new("stage-cleanup");
        let mut index =
            Index::open_with_staging_dir(dir.path("index.db"), dir.path("staging")).unwrap();
        index.set_fs(Arc::new(fs.clone()));
        let rig = Self {
            fs,
            device,
            mount,
            index,
            dir,
        };
        for directory in 0..6 {
            rig.put(&format!("d{directory}/a.bin"), 10);
            rig.put(&format!("d{directory}/b.bin"), 10);
        }
        rig
    }

    pub(super) fn put(&self, relative: &str, size: usize) {
        self.fs.write(self.mount.join(relative), &vec![0_u8; size]);
    }

    pub(super) fn lease(&self) -> VolumeLease {
        test_lease(&self.index, &self.mount)
    }

    pub(super) fn scan_with(
        &mut self,
        options: &ScanOptions,
        cancel: &CancelToken,
        progress: &dyn crate::progress::ProgressSink<crate::scan::ScanProgress>,
        guard: &dyn crate::lease_guard::ScanGuard,
    ) -> crate::Result<ScanSummary> {
        let lease = self.lease();
        self.index
            .scan(&lease, Path::new(""), options, progress, cancel, guard)
    }

    pub(super) fn scan_ok(&mut self) -> ScanSummary {
        let options = one_thread();
        self.scan_with(&options, &CancelToken::new(), &NoProgress, &UncheckedLease)
            .unwrap()
    }

    pub(super) fn staged_files(&self) -> Vec<String> {
        match std::fs::read_dir(self.dir.path("staging")) {
            Ok(entries) => entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) fn count(&self, sql: &str) -> i64 {
        self.index
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    pub(super) fn last_scan(&self) -> (String, Option<String>) {
        self.index
            .connection()
            .query_row(
                "SELECT status, interrupt_reason FROM scans ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    /// The parts of the index a failed scan must leave alone.
    pub(super) fn index_state(&self) -> (i64, i64, i64, i64) {
        (
            self.count("SELECT COUNT(*) FROM entries"),
            self.count("SELECT COUNT(*) FROM changes"),
            self.count("SELECT index_generation FROM volumes"),
            self.count("SELECT COALESCE(last_scan_id, 0) FROM volumes"),
        )
    }
}

pub(super) fn one_thread() -> ScanOptions {
    ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    }
}

fn stale(_: &VolumeLease) -> LeaseVerdict {
    LeaseVerdict::Stale
}

fn identity_changed(_: &VolumeLease) -> LeaseVerdict {
    LeaseVerdict::IdentityChanged
}

#[test]
fn a_successful_scan_leaves_no_stage_behind() {
    let mut rig = Rig::new();
    let summary = rig.scan_ok();
    assert_eq!((summary.files, summary.total_bytes), (12, 120));
    assert_eq!(rig.last_scan().0, "completed");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_cancellation_during_the_walk_removes_the_incomplete_stage() {
    let mut rig = Rig::new();
    let (rule, hang) = Rule::hang();
    rig.fs
        .inject(rule.op(Op::ReadDir).under(rig.mount.join("d3")));
    let cancel = CancelToken::new();

    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(hang.wait_until_blocked(1, Duration::from_secs(10)));
            std::thread::sleep(Duration::from_millis(50));
            cancel.cancel();
        });
        rig.scan_with(&one_thread(), &cancel, &NoProgress, &UncheckedLease)
    });

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
    hang.release();
}

#[test]
fn a_device_lost_during_the_walk_removes_the_incomplete_stage() {
    let mut rig = Rig::new();
    // Same trigger as the A2 scenarios: the device disappears at the 13th call.
    rig.fs.inject(Rule::disconnect(rig.device).from_call(13));

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &UncheckedLease,
        )
        .unwrap_err();

    assert!(matches!(error, Error::DeviceLost { .. }), "{error:?}");
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_stale_lease_removes_the_stage_and_leaves_the_previous_index_alone() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let before = rig.index_state();

    let error = rig
        .scan_with(&one_thread(), &CancelToken::new(), &NoProgress, &stale)
        .unwrap_err();

    assert!(matches!(error, Error::LeaseStale { .. }), "{error:?}");
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("lease_stale".to_string()))
    );
    assert_eq!(rig.index_state(), before);
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_changed_identity_removes_the_stage_and_leaves_the_previous_index_alone() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let before = rig.index_state();

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &identity_changed,
        )
        .unwrap_err();

    assert!(matches!(error, Error::IdentityChanged { .. }), "{error:?}");
    assert_eq!(
        rig.last_scan(),
        (
            "interrupted".to_string(),
            Some("identity_changed".to_string())
        )
    );
    assert_eq!(rig.index_state(), before);
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_cancellation_while_the_guard_runs_removes_the_stage() {
    let mut rig = Rig::new();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let guard = |_: &VolumeLease| {
        trigger.cancel();
        LeaseVerdict::Current
    };

    let result = rig.scan_with(&one_thread(), &cancel, &NoProgress, &guard);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries"), 0);
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_cancellation_during_the_apply_rolls_back_and_removes_the_completed_stage() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let before = rig.index_state();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    // Progress is reported while the stage is replayed, so this cancels during the apply.
    let sink = move |_: crate::scan::ScanProgress| trigger.cancel();
    let options = ScanOptions {
        threads: 1,
        progress_interval: 1,
        ..ScanOptions::default()
    };
    let calls = Cell::new(0);
    let guard = |_: &VolumeLease| {
        calls.set(calls.get() + 1);
        LeaseVerdict::Current
    };

    let result = rig.scan_with(&options, &cancel, &sink, &guard);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(calls.get(), 1, "the guard answered before the apply began");
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(rig.index_state(), before, "the apply was rolled back");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn the_guard_runs_while_no_write_transaction_is_open() {
    let mut rig = Rig::new();
    let database = rig.dir.path("index.db");
    let write_lock_was_free = Cell::new(None);
    let guard = |_: &VolumeLease| {
        let probe = rusqlite::Connection::open(&database).unwrap();
        probe.busy_timeout(Duration::ZERO).unwrap();
        write_lock_was_free.set(Some(
            probe.execute_batch("BEGIN IMMEDIATE; ROLLBACK;").is_ok(),
        ));
        LeaseVerdict::Current
    };

    rig.scan_with(&one_thread(), &CancelToken::new(), &NoProgress, &guard)
        .unwrap();

    assert_eq!(
        write_lock_was_free.get(),
        Some(true),
        "a probing guard must not hold the write lock"
    );
}

#[test]
fn the_guard_sees_an_index_the_scan_has_not_touched() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let seen = Cell::new(None);
    let database = rig.dir.path("index.db");
    let guard = |_: &VolumeLease| {
        let probe = rusqlite::Connection::open(&database).unwrap();
        let rows: i64 = probe
            .query_row(
                "SELECT COUNT(*) FROM entries WHERE name = 'new.bin'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        seen.set(Some(rows));
        LeaseVerdict::Current
    };

    rig.scan_with(&one_thread(), &CancelToken::new(), &NoProgress, &guard)
        .unwrap();

    assert_eq!(seen.get(), Some(0), "nothing is applied before the guard");
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'new.bin'"),
        1
    );
}

#[test]
fn a_completed_stage_whose_apply_failed_for_a_database_reason_is_kept() {
    let mut rig = Rig::new();
    rig.index
        .test_batch(
            "CREATE TRIGGER refuse_entries BEFORE INSERT ON entries
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END;",
        )
        .unwrap();

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &UncheckedLease,
        )
        .unwrap_err();

    assert!(matches!(error, Error::Database(_)), "{error:?}");
    assert_eq!(rig.last_scan().0, "failed");
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries"), 0);
    let kept = rig.staged_files();
    assert_eq!(kept.len(), 1, "{kept:?}");
    // The kept stage is complete and readable.
    let stage = StageStore::read_completed(rig.dir.path("staging").join(&kept[0])).unwrap();
    assert_eq!(stage.directories.len(), 7, "the root and six directories");
}

#[test]
fn progress_of_the_apply_reaches_the_sink_on_the_calling_thread() {
    let mut rig = Rig::new();
    let caller = std::thread::current().id();
    let threads = std::sync::Mutex::new(Vec::new());
    let sink = |_: crate::scan::ScanProgress| {
        threads.lock().unwrap().push(std::thread::current().id());
    };
    let options = ScanOptions {
        threads: 1,
        progress_interval: 1,
        ..ScanOptions::default()
    };

    rig.scan_with(&options, &CancelToken::new(), &sink, &UncheckedLease)
        .unwrap();

    let threads = threads.lock().unwrap();
    assert!(
        threads.len() >= 12,
        "one report per applied entry, got {}",
        threads.len()
    );
    assert!(threads.iter().all(|thread| *thread == caller));
}

// ---- the writer's epoch check and the generation check (A3.3c) ----

/// An epoch source that answers from a script (then `true`) and records who asked.
#[derive(Default)]
struct ScriptedEpoch {
    answers: Mutex<VecDeque<bool>>,
    asked_on: Mutex<Vec<std::thread::ThreadId>>,
}

impl ScriptedEpoch {
    fn with(answers: &[bool]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().copied().collect()),
            asked_on: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> usize {
        self.asked_on.lock().unwrap().len()
    }
}

impl EpochCheck for ScriptedEpoch {
    fn is_current(&self, _: &VolumeLease) -> bool {
        self.asked_on
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        self.answers.lock().unwrap().pop_front().unwrap_or(true)
    }
}

/// A guard that answers `Current` and hands the writer an epoch source.
struct EpochGuard(Arc<dyn EpochCheck>);

impl ScanGuard for EpochGuard {
    fn check(&self, _: &VolumeLease) -> LeaseVerdict {
        LeaseVerdict::Current
    }

    fn epoch_check(&self) -> Option<Arc<dyn EpochCheck>> {
        Some(Arc::clone(&self.0))
    }
}

/// A guard that lets "somebody else" change the volume's index while the scan is between its walk
/// and its apply, the way a second writer would.
struct InterferingGuard(IndexWriter);

impl ScanGuard for InterferingGuard {
    fn check(&self, _: &VolumeLease) -> LeaseVerdict {
        self.0
            .call(|connection| {
                connection.execute(
                    "UPDATE volumes SET index_generation = index_generation + 1",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        LeaseVerdict::Current
    }
}

fn generation(rig: &Rig) -> i64 {
    rig.count("SELECT index_generation FROM volumes")
}

#[test]
fn a_scan_asks_the_epoch_twice_on_the_writer_thread_and_bumps_the_generation_once() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let before = generation(&rig);
    let epoch = ScriptedEpoch::with(&[]);
    let guard = EpochGuard(epoch.clone());

    rig.scan_with(&one_thread(), &CancelToken::new(), &NoProgress, &guard)
        .unwrap();

    assert_eq!(
        epoch.calls(),
        2,
        "once before the transaction, once before the commit"
    );
    let caller = std::thread::current().id();
    assert!(
        epoch
            .asked_on
            .lock()
            .unwrap()
            .iter()
            .all(|thread| *thread != caller)
    );
    assert_eq!(generation(&rig), before + 1);
    assert_eq!(rig.last_scan().0, "completed");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_lease_that_is_stale_before_the_transaction_never_opens_it() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let before = rig.index_state();
    let epoch = ScriptedEpoch::with(&[false]);

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &EpochGuard(epoch.clone()),
        )
        .unwrap_err();

    assert!(matches!(error, Error::LeaseStale { .. }), "{error:?}");
    assert_eq!(epoch.calls(), 1, "the transaction was never begun");
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("lease_stale".to_string()))
    );
    assert_eq!(rig.index_state(), before);
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_lease_that_goes_stale_during_the_apply_rolls_the_whole_scan_back() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    rig.put("d1/b.bin", 99);
    let before = rig.index_state();
    // Current before the transaction, stale right before the commit.
    let epoch = ScriptedEpoch::with(&[true, false]);

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &EpochGuard(epoch.clone()),
        )
        .unwrap_err();

    assert!(matches!(error, Error::LeaseStale { .. }), "{error:?}");
    assert_eq!(epoch.calls(), 2);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("lease_stale".to_string()))
    );
    assert_eq!(rig.index_state(), before, "nothing of the replay survived");
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'new.bin'"),
        0
    );
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_scan_whose_index_was_changed_meanwhile_is_refused_and_applies_nothing() {
    let mut rig = Rig::new();
    rig.scan_ok();
    rig.put("d0/new.bin", 7);
    let (entries, changes, generation_before, last_scan) = rig.index_state();
    let guard = InterferingGuard(rig.index.writer().clone());

    let error = rig
        .scan_with(&one_thread(), &CancelToken::new(), &NoProgress, &guard)
        .unwrap_err();

    assert!(matches!(error, Error::IndexChanged { .. }), "{error:?}");
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("index_changed".to_string()))
    );
    // Only the interfering writer's own change is there; the scan applied nothing.
    assert_eq!(
        rig.index_state(),
        (entries, changes, generation_before + 1, last_scan)
    );
    assert_eq!(
        rig.staged_files(),
        Vec::<String>::new(),
        "the stage is worthless and removed"
    );
}

#[test]
fn a_scan_started_after_a_reset_uses_the_new_generation() {
    let mut rig = Rig::new();
    rig.scan_ok();
    let volume = rig.lease().volume_id;
    rig.index.reset_volume_index(volume).unwrap();
    let after_reset = generation(&rig);

    let summary = rig.scan_ok();

    assert_eq!(summary.files, 12);
    assert_eq!(generation(&rig), after_reset + 1);
    assert_eq!(rig.last_scan().0, "completed");
}

#[test]
fn a_guard_without_an_epoch_source_leaves_the_writer_unchecked() {
    let mut rig = Rig::new();
    // UncheckedLease supplies no epoch check; the scan must not need one.
    let summary = rig.scan_ok();
    assert_eq!(summary.files, 12);
    assert_eq!(rig.last_scan().0, "completed");
}
