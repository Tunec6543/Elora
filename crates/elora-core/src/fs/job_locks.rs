//! Tests of the per-volume job lock around `Index::scan` (A3.4a).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use super::stage_cleanup::{Rig, one_thread};
use crate::Error;
use crate::jobs::JobKind;
use crate::lease_guard::{LeaseVerdict, UncheckedLease};
use crate::progress::{CancelToken, NoProgress};
use crate::scan::{ScanOptions, ScanProgress};
use crate::testutil::test_lease;
use crate::volume::registry::VolumeLease;

fn running(rig: &Rig) -> Option<JobKind> {
    rig.index.jobs().running(rig.lease().volume_id)
}

#[test]
fn a_scan_of_a_busy_volume_is_refused_before_it_touches_anything() {
    let mut rig = Rig::new();
    let lease = rig.lease();
    let held = rig
        .index
        .jobs()
        .try_acquire(lease.volume_id, JobKind::Scan)
        .unwrap();
    let scans = rig.count("SELECT COUNT(*) FROM scans");
    let roots = rig.count("SELECT COUNT(*) FROM roots");
    let samples = rig.count("SELECT COUNT(*) FROM volume_samples");
    let calls = rig.fs.calls();

    let error = rig
        .scan_with(
            &one_thread(),
            &CancelToken::new(),
            &NoProgress,
            &UncheckedLease,
        )
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::VolumeBusy {
                running: JobKind::Scan,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans"),
        scans,
        "no scan row"
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM roots"), roots, "no root");
    assert_eq!(rig.count("SELECT COUNT(*) FROM volume_samples"), samples);
    assert_eq!(rig.fs.calls(), calls, "no filesystem operation at all");
    assert_eq!(rig.staged_files(), Vec::<String>::new(), "no stage");
    assert_eq!(rig.index.abandoned_workers(), 0);
    // The holder's job is untouched, and once it lets go the scan works.
    assert_eq!(running(&rig), Some(JobKind::Scan));
    drop(held);
    assert_eq!(rig.scan_ok().files, 12);
}

#[test]
fn the_permit_is_released_after_a_successful_scan() {
    let mut rig = Rig::new();
    rig.scan_ok();
    assert_eq!(running(&rig), None);
    assert_eq!(rig.scan_ok().files, 12, "the next scan is not refused");
}

#[test]
fn the_permit_is_released_after_a_failed_scan() {
    let mut rig = Rig::new();
    let lease = rig.lease();

    let error = rig
        .index
        .scan(
            &lease,
            Path::new("does-not-exist"),
            &one_thread(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap_err();

    assert!(!matches!(error, Error::VolumeBusy { .. }), "{error:?}");
    assert_eq!(running(&rig), None);
    assert_eq!(rig.scan_ok().files, 12);
}

#[test]
fn the_permit_is_released_after_a_cancelled_scan() {
    let mut rig = Rig::new();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let sink = move |_: ScanProgress| trigger.cancel();
    let options = ScanOptions {
        threads: 1,
        progress_interval: 1,
        ..ScanOptions::default()
    };

    let result = rig.scan_with(&options, &cancel, &sink, &UncheckedLease);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(running(&rig), None);
    assert_eq!(rig.scan_ok().files, 12);
}

#[test]
fn the_permit_is_released_after_a_panic_and_the_next_scan_recovers_the_volume() {
    let mut rig = Rig::new();
    let guard = |_: &VolumeLease| -> LeaseVerdict { panic!("a guard that dies") };
    let options = one_thread();
    let cancel = CancelToken::new();

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        rig.scan_with(&options, &cancel, &NoProgress, &guard)
    }));

    assert!(outcome.is_err(), "the panic reaches the caller");
    assert_eq!(running(&rig), None, "unwinding released the volume");
    // The dead scan is still marked running; only this volume's next scan clears it.
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans WHERE status = 'running'"),
        1
    );
    assert_eq!(rig.scan_ok().files, 12);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans WHERE status = 'running'"),
        0
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans WHERE status = 'failed'"),
        1
    );
}

// ---- sessions share the job locks, the budgets and the filesystem (A3.4b) ----

pub(super) fn second_volume(rig: &Rig) -> VolumeLease {
    let device = rig.fs.add_device();
    let mount = PathBuf::from("/m/sd");
    rig.fs.mount(device, &mount);
    for directory in 0..3 {
        rig.fs
            .write(mount.join(format!("s{directory}/x.bin")), &[0_u8; 5]);
    }
    test_lease(&rig.index, &mount)
}

#[test]
fn a_session_scans_through_the_filesystem_and_writer_of_its_index() {
    let rig = Rig::new();
    let lease = rig.lease();
    let mut session = rig.index.session().unwrap();
    assert!(rig.index.shares_state_with(&session));

    let summary = session
        .scan(
            &lease,
            Path::new(""),
            &one_thread(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();

    // The index that made the session reads the result the session committed.
    assert_eq!(summary.files, 12);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE is_dir = 0"),
        12
    );
    assert_eq!(rig.last_scan().0, "completed");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
    assert_eq!(running(&rig), None);
}

#[test]
fn the_job_lock_is_shared_between_an_index_and_its_sessions() {
    let rig = Rig::new();
    let lease = rig.lease();
    let mut session = rig.index.session().unwrap();
    let held = rig
        .index
        .jobs()
        .try_acquire(lease.volume_id, JobKind::Scan)
        .unwrap();
    let calls = rig.fs.calls();
    let scans = rig.count("SELECT COUNT(*) FROM scans");

    let error = session
        .scan(
            &lease,
            Path::new(""),
            &one_thread(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap_err();

    assert!(matches!(error, Error::VolumeBusy { .. }), "{error:?}");
    assert_eq!(rig.fs.calls(), calls);
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans);
    drop(held);
}

#[test]
fn an_exhausted_budget_of_one_volume_does_not_stop_another_volume() {
    let mut rig = Rig::new();
    let first = rig.lease();
    let second = second_volume(&rig);
    rig.index.set_max_abandoned_workers(2); // one worker plus one probe thread
    let _all_of_the_first = rig
        .index
        .abandon_ledger(first.volume_id)
        .reserve(2)
        .expect("the whole budget of the first volume");

    let refused = rig.index.scan(
        &first,
        Path::new(""),
        &one_thread(),
        &NoProgress,
        &CancelToken::new(),
        &UncheckedLease,
    );
    assert!(matches!(refused, Err(Error::Io { .. })), "{refused:?}");
    assert_eq!(running(&rig), None, "a refused scan gives the volume back");

    let summary = rig
        .index
        .scan(
            &second,
            Path::new(""),
            &one_thread(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();
    assert_eq!(summary.files, 3);
}
