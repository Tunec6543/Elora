//! Scans of several volumes at once, through the coordinator (A3.4c).
//!
//! Every test uses two volumes on a fake filesystem. A hang rule holds one scan's directory read
//! open, which makes "the other volume finished while this one was still running" a fact the test
//! observes instead of a matter of timing.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::fake::{DeviceId, FakeFs, HangGuard, Op, Rule};
use crate::Error;
use crate::coordinator::{ScanCoordinator, ScanJob};
use crate::index::{Index, StageStore};
use crate::jobs::JobKind;
use crate::lease_guard::{LeaseVerdict, ScanGuard, UncheckedLease};
use crate::progress::NoProgress;
use crate::scan::{ScanOptions, ScanProgress, ScanSummary};
use crate::testutil::{TempDir, test_lease};
use crate::volume::registry::VolumeLease;

struct World {
    fs: FakeFs,
    dir: TempDir,
    coordinator: ScanCoordinator,
    a: VolumeLease,
    b: VolumeLease,
    device_a: DeviceId,
    mount_a: PathBuf,
    mount_b: PathBuf,
}

impl World {
    /// Volume A: four directories with two files each (8 files). Volume B: three directories
    /// with one file each (3 files).
    fn new() -> Self {
        let fs = FakeFs::new();
        let device_a = fs.add_device();
        let device_b = fs.add_device();
        let (mount_a, mount_b) = (PathBuf::from("/m/a"), PathBuf::from("/m/b"));
        fs.mount(device_a, &mount_a);
        fs.mount(device_b, &mount_b);
        for directory in 0..4 {
            fs.write(mount_a.join(format!("d{directory}/one.bin")), &[0_u8; 10]);
            fs.write(mount_a.join(format!("d{directory}/two.bin")), &[0_u8; 10]);
        }
        for directory in 0..3 {
            fs.write(mount_b.join(format!("e{directory}/only.bin")), &[0_u8; 5]);
        }
        let dir = TempDir::new("concurrent-scans");
        let mut index =
            Index::open_with_staging_dir(dir.path("index.db"), dir.path("staging")).unwrap();
        index.set_fs(Arc::new(fs.clone()));
        let (a, b) = (test_lease(&index, &mount_a), test_lease(&index, &mount_b));
        Self {
            fs,
            dir,
            coordinator: ScanCoordinator::new(index),
            a,
            b,
            device_a,
            mount_a,
            mount_b,
        }
    }

    fn spawn(
        &mut self,
        lease: &VolumeLease,
        options: ScanOptions,
        guard: impl ScanGuard + Send + 'static,
    ) -> crate::Result<ScanJob> {
        self.coordinator
            .spawn(lease.clone(), "", options, Arc::new(NoProgress), guard)
    }

    fn count(&self, sql: &str, volume: &VolumeLease) -> i64 {
        self.coordinator
            .index()
            .connection()
            .query_row(sql, [volume.volume_id.0], |row| row.get(0))
            .unwrap()
    }

    fn files_of(&self, volume: &VolumeLease) -> i64 {
        self.count(
            "SELECT COUNT(*) FROM entries e JOIN roots r ON r.id = e.root_id
             WHERE r.volume_id = ?1 AND e.is_dir = 0",
            volume,
        )
    }

    fn generation_of(&self, volume: &VolumeLease) -> i64 {
        self.count("SELECT index_generation FROM volumes WHERE id = ?1", volume)
    }

    fn last_scan_of(&self, volume: &VolumeLease) -> (String, Option<String>) {
        self.coordinator
            .index()
            .connection()
            .query_row(
                "SELECT s.status, s.interrupt_reason FROM scans s JOIN roots r ON r.id = s.root_id
                 WHERE r.volume_id = ?1 ORDER BY s.id DESC LIMIT 1",
                [volume.volume_id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn running(&self, volume: &VolumeLease) -> Option<JobKind> {
        self.coordinator.index().jobs().running(volume.volume_id)
    }

    fn staged_files(&self) -> usize {
        // SQLite keeps a `-journal` next to a stage while it is being written, and the scan's main
        // thread writes while a test looks; only the stages themselves are counted.
        std::fs::read_dir(self.dir.path("staging")).map_or(0, |entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().ends_with(".sqlite"))
                .count()
        })
    }

    /// Holds the directory read of `directory` (under `mount`) until the guard is released.
    fn hang_read(&self, mount: &Path, directory: &str) -> HangGuard {
        let (rule, hang) = Rule::hang();
        self.fs
            .inject(rule.op(Op::ReadDir).under(mount.join(directory)));
        hang
    }
}

fn one_worker() -> ScanOptions {
    ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    }
}

fn blocked(hang: &HangGuard) {
    assert!(
        hang.wait_until_blocked(1, Duration::from_secs(10)),
        "the read never blocked"
    );
}

#[test]
fn two_volumes_scan_side_by_side_and_both_are_indexed() {
    let mut world = World::new();
    let hang = world.hang_read(&world.mount_a.clone(), "d1");
    let (a, b) = (world.a.clone(), world.b.clone());

    let job_a = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    blocked(&hang);
    // Volume B, with the default worker count, runs to the end while A is held up.
    let job_b = world
        .spawn(&b, ScanOptions::default(), UncheckedLease)
        .unwrap();
    let summary_b: ScanSummary = job_b.join().unwrap();
    assert_eq!(summary_b.files, 3);
    assert!(!job_a.is_finished(), "A is still waiting for its directory");
    assert_eq!(world.running(&a), Some(JobKind::Scan));
    assert_eq!(world.running(&b), None);
    assert_eq!(
        world.files_of(&a),
        0,
        "nothing of A is applied before its stage is complete"
    );

    hang.release();
    assert_eq!(job_a.join().unwrap().files, 8);

    assert_eq!((world.files_of(&a), world.files_of(&b)), (8, 3));
    assert_eq!((world.generation_of(&a), world.generation_of(&b)), (1, 1));
    assert_eq!(world.last_scan_of(&a).0, "completed");
    assert_eq!(world.last_scan_of(&b).0, "completed");
    assert_eq!((world.running(&a), world.running(&b)), (None, None));
    assert_eq!(world.staged_files(), 0, "every stage is removed");
}

#[test]
fn a_second_scan_of_a_volume_that_is_being_scanned_is_refused_at_once() {
    let mut world = World::new();
    let hang = world.hang_read(&world.mount_a.clone(), "d1");
    let a = world.a.clone();
    let job = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    blocked(&hang);
    let calls = world.fs.calls();
    let scans = world.count(
        "SELECT COUNT(*) FROM scans s JOIN roots r ON r.id = s.root_id WHERE r.volume_id = ?1",
        &a,
    );
    let staged = world.staged_files();

    let refused = world.spawn(&a, one_worker(), UncheckedLease);

    assert!(
        matches!(
            refused,
            Err(Error::VolumeBusy {
                running: JobKind::Scan,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(world.fs.calls(), calls, "no filesystem operation");
    assert_eq!(
        world.count(
            "SELECT COUNT(*) FROM scans s JOIN roots r ON r.id = s.root_id WHERE r.volume_id = ?1",
            &a
        ),
        scans,
        "no scan row"
    );
    assert_eq!(world.staged_files(), staged, "no second stage");
    assert!(!job.is_finished(), "the running scan is untouched");

    hang.release();
    assert_eq!(job.join().unwrap().files, 8);
    // The volume is free again.
    let again = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    assert_eq!(again.join().unwrap().files, 8);
}

#[test]
fn a_cleanup_on_the_volume_also_refuses_a_scan() {
    let mut world = World::new();
    let a = world.a.clone();
    let cleanup = world
        .coordinator
        .index()
        .jobs()
        .try_acquire(a.volume_id, JobKind::Cleanup)
        .unwrap();

    let refused = world.spawn(&a, one_worker(), UncheckedLease);

    assert!(
        matches!(
            refused,
            Err(Error::VolumeBusy {
                running: JobKind::Cleanup,
                ..
            })
        ),
        "{refused:?}"
    );
    drop(cleanup);
    assert_eq!(
        world
            .spawn(&a, one_worker(), UncheckedLease)
            .unwrap()
            .join()
            .unwrap()
            .files,
        8
    );
}

#[test]
fn cancelling_one_scan_does_not_disturb_the_other() {
    let mut world = World::new();
    let hang_a = world.hang_read(&world.mount_a.clone(), "d1");
    let hang_b = world.hang_read(&world.mount_b.clone(), "e1");
    let (a, b) = (world.a.clone(), world.b.clone());
    let job_a = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    let job_b = world.spawn(&b, one_worker(), UncheckedLease).unwrap();
    blocked(&hang_a);
    blocked(&hang_b);

    job_a.cancel();
    let result = job_a.join();

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(world.last_scan_of(&a).0, "cancelled");
    assert_eq!(world.running(&a), None);
    assert!(!job_b.is_finished(), "B is still running");
    assert_eq!(world.running(&b), Some(JobKind::Scan));

    hang_b.release();
    assert_eq!(job_b.join().unwrap().files, 3);
    assert_eq!(world.last_scan_of(&b).0, "completed");
    assert_eq!((world.files_of(&a), world.files_of(&b)), (0, 3));
    assert_eq!((world.generation_of(&a), world.generation_of(&b)), (0, 1));
    drop(hang_a);
}

#[test]
fn a_device_lost_on_one_volume_does_not_stop_the_other() {
    let mut world = World::new();
    let hang_a = world.hang_read(&world.mount_a.clone(), "d1");
    let hang_b = world.hang_read(&world.mount_b.clone(), "e1");
    let (a, b) = (world.a.clone(), world.b.clone());
    let job_a = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    let job_b = world.spawn(&b, one_worker(), UncheckedLease).unwrap();
    blocked(&hang_a);
    blocked(&hang_b);

    world.fs.disconnect(world.device_a);
    hang_a.release();
    let result = job_a.join();

    assert!(
        matches!(result, Err(Error::DeviceLost { .. })),
        "{result:?}"
    );
    assert_eq!(
        world.last_scan_of(&a),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(
        world.count("SELECT online FROM volumes WHERE id = ?1", &a),
        0
    );
    assert!(!job_b.is_finished(), "B never noticed");

    hang_b.release();
    assert_eq!(job_b.join().unwrap().files, 3);
    assert_eq!(
        world.count("SELECT online FROM volumes WHERE id = ?1", &b),
        1
    );
    assert_eq!(world.last_scan_of(&b).0, "completed");
    assert_eq!((world.files_of(&a), world.files_of(&b)), (0, 3));
}

struct PanickingGuard;

impl ScanGuard for PanickingGuard {
    fn check(&self, _: &VolumeLease) -> LeaseVerdict {
        panic!("a guard that dies on the scan thread");
    }
}

#[test]
fn a_scan_thread_that_panics_is_an_error_and_gives_the_volume_back() {
    let mut world = World::new();
    let (a, b) = (world.a.clone(), world.b.clone());

    let job = world.spawn(&a, one_worker(), PanickingGuard).unwrap();
    let result = job.join();

    assert!(matches!(result, Err(Error::System(_))), "{result:?}");
    assert_eq!(world.running(&a), None);
    // The other volume never noticed, and this one recovers on its next scan.
    assert_eq!(
        world
            .spawn(&b, one_worker(), UncheckedLease)
            .unwrap()
            .join()
            .unwrap()
            .files,
        3
    );
    assert_eq!(
        world
            .spawn(&a, one_worker(), UncheckedLease)
            .unwrap()
            .join()
            .unwrap()
            .files,
        8
    );
    assert_eq!(world.last_scan_of(&a).0, "completed");
}

#[test]
fn dropping_a_job_cancels_the_scan_and_waits_for_it() {
    let mut world = World::new();
    let hang = world.hang_read(&world.mount_a.clone(), "d1");
    let a = world.a.clone();
    let job = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    blocked(&hang);

    drop(job);

    // The scan has ended (cancelled), its volume is free and its stage is gone.
    assert_eq!(world.last_scan_of(&a).0, "cancelled");
    assert_eq!(world.running(&a), None);
    assert_eq!(world.staged_files(), 0);
    drop(hang);
}

#[test]
fn dropping_the_coordinator_cancels_and_joins_its_jobs() {
    let mut world = World::new();
    let hang = world.hang_read(&world.mount_a.clone(), "d1");
    let a = world.a.clone();
    let observer = world.coordinator.index().session().unwrap();
    let job = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    blocked(&hang);

    drop(world.coordinator);

    assert!(job.is_finished());
    let status: String = observer
        .connection()
        .query_row(
            "SELECT status FROM scans ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "cancelled");
    assert_eq!(observer.jobs().running(a.volume_id), None);
    assert!(
        job.join().is_err(),
        "the result went with the cancelled scan"
    );
    drop(hang);
}

#[test]
fn the_index_of_a_coordinator_stays_readable_while_scans_run() {
    let mut world = World::new();
    let hang = world.hang_read(&world.mount_a.clone(), "d1");
    let a = world.a.clone();
    let job = world.spawn(&a, one_worker(), UncheckedLease).unwrap();
    blocked(&hang);

    // The caller is not blocked by the scan: it reads, and the running scan is visible.
    let running: i64 = world
        .coordinator
        .index()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM scans WHERE status = 'running'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(running, 1);

    hang.release();
    job.join().unwrap();
}

// ---- the applies of two volumes run one after the other, in queue order (A4b-2) ----

/// Holds a scan inside its apply: the first progress report blocks until the gate is opened.
struct Gate {
    state: Mutex<(bool, bool)>, // (a report has entered, the gate is open)
    changed: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((false, false)),
            changed: Condvar::new(),
        })
    }

    fn pass(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn wait_entered(&self, timeout: Duration) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| !state.0)
            .unwrap_or_else(PoisonError::into_inner);
        state.0
    }

    fn open(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }
}

/// Opens a gate when dropped, so that a failing test does not leave a scan stuck behind it (the
/// jobs are joined when they are dropped).
struct OpenOnDrop(Arc<Gate>);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

/// Says when its scan has finished walking: the next thing that scan does is hand its stage to
/// the writer.
struct WalkDone(mpsc::Sender<()>);

impl ScanGuard for WalkDone {
    fn check(&self, _: &VolumeLease) -> LeaseVerdict {
        let _ = self.0.send(());
        LeaseVerdict::Current
    }
}

#[test]
fn the_applies_of_two_staged_volumes_run_one_after_the_other_in_queue_order() {
    let mut world = World::new();
    let (a, b) = (world.a.clone(), world.b.clone());
    // The order in which the applies commit, written inside each apply's own transaction.
    world
        .coordinator
        .index()
        .test_batch(
            "CREATE TABLE apply_log (seq INTEGER PRIMARY KEY, volume_id INTEGER NOT NULL);
             CREATE TRIGGER log_applied AFTER UPDATE OF status ON scans WHEN NEW.status = 'completed'
             BEGIN
                 INSERT INTO apply_log (volume_id) SELECT volume_id FROM roots WHERE id = NEW.root_id;
             END;",
        )
        .unwrap();
    let applied = |world: &World| -> Vec<i64> {
        world
            .coordinator
            .index()
            .connection()
            .prepare("SELECT volume_id FROM apply_log ORDER BY seq")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap()
    };

    // Volume B starts first (its scan row and its walk begin), and its walk is held up. Starting a
    // scan is itself a write, so it has to happen before the writer is occupied.
    let hang_b = world.hang_read(&world.mount_b.clone(), "e1");
    let (walked, walk_done) = mpsc::channel();
    let job_b = world.spawn(&b, one_worker(), WalkDone(walked)).unwrap();
    blocked(&hang_b);

    // Volume A walks, stages and starts applying; its apply is held open inside its transaction.
    let gate = Gate::new();
    let sink_gate = Arc::clone(&gate);
    let options = ScanOptions {
        threads: 1,
        progress_interval: 1,
        ..ScanOptions::default()
    };
    let job_a = world
        .coordinator
        .spawn(
            a.clone(),
            "",
            options,
            Arc::new(move |_: ScanProgress| sink_gate.pass()),
            UncheckedLease,
        )
        .unwrap();
    let _opener = OpenOnDrop(Arc::clone(&gate));
    assert!(
        gate.wait_entered(Duration::from_secs(10)),
        "A never reached its apply"
    );

    // B resumes, finishes walking and stages, and then has to wait for the writer.
    hang_b.release();
    walk_done
        .recv_timeout(Duration::from_secs(10))
        .expect("B never finished walking");
    let both_staged = |world: &World| -> bool {
        let completed = std::fs::read_dir(world.dir.path("staging"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| StageStore::read_completed(entry.path()).is_ok())
                    .count()
            })
            .unwrap_or(0);
        completed == 2
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !both_staged(&world) {
        assert!(Instant::now() < deadline, "B's stage never became complete");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100)); // B's apply is now waiting in the queue

    // Both stages exist, one apply is open and the other waits: readers see neither.
    assert!(
        !job_b.is_finished(),
        "B cannot apply while A holds the writer"
    );
    assert_eq!(applied(&world), Vec::<i64>::new(), "no apply has committed");
    assert_eq!((world.files_of(&a), world.files_of(&b)), (0, 0));
    assert_eq!(world.last_scan_of(&a).0, "running");
    assert_eq!(world.last_scan_of(&b).0, "running");
    assert_eq!((world.generation_of(&a), world.generation_of(&b)), (0, 0));

    gate.open();
    assert_eq!(job_a.join().unwrap().files, 8);
    assert_eq!(job_b.join().unwrap().files, 3);

    // B started first but A reached the writer first, so A committed first: the order of the
    // commits is the order of the applies in the queue; each commit was atomic and complete.
    assert_eq!(applied(&world), vec![a.volume_id.0, b.volume_id.0]);
    assert_eq!((world.files_of(&a), world.files_of(&b)), (8, 3));
    assert_eq!((world.generation_of(&a), world.generation_of(&b)), (1, 1));
    assert_eq!(world.staged_files(), 0);
}
