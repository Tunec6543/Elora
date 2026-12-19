//! Tests of `Index::begin_cleanup` and `CleanupPermit` (Phase C, C1/C3): the cleanup lock of a
//! volume excludes scans and other cleanups of that volume, never touches other volumes and
//! releases itself on every way out.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::stage_cleanup::{Rig, one_thread};
use crate::Error;
use crate::jobs::JobKind;
use crate::lease_guard::UncheckedLease;
use crate::progress::{CancelToken, NoProgress};
use crate::volume::VolumeId;

#[test]
fn a_cleanup_permit_names_its_volume_and_marks_the_volume_busy() {
    let rig = Rig::new();
    let volume = rig.lease().volume_id;
    let permit = rig.index.begin_cleanup(volume).unwrap();
    assert_eq!(permit.volume_id(), volume);
    assert_eq!(rig.index.jobs().running(volume), Some(JobKind::Cleanup));
    drop(permit);
    assert_eq!(rig.index.jobs().running(volume), None);
}

#[test]
fn a_second_cleanup_of_the_same_volume_is_refused_at_once() {
    let rig = Rig::new();
    let volume = rig.lease().volume_id;
    let _first = rig.index.begin_cleanup(volume).unwrap();
    let error = rig.index.begin_cleanup(volume).unwrap_err();
    assert!(
        matches!(
            error,
            Error::VolumeBusy {
                running: JobKind::Cleanup,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_cleanup_is_refused_while_a_scan_of_the_volume_runs_and_touches_nothing() {
    let rig = Rig::new();
    let volume = rig.lease().volume_id;
    let held = rig.index.jobs().try_acquire(volume, JobKind::Scan).unwrap();
    let calls = rig.fs.calls();
    let error = rig.index.begin_cleanup(volume).unwrap_err();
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
    assert_eq!(rig.fs.calls(), calls, "no filesystem operation at all");
    drop(held);
    drop(rig.index.begin_cleanup(volume).unwrap());
}

#[test]
fn a_scan_is_refused_while_a_cleanup_of_the_volume_runs_and_creates_nothing() {
    let mut rig = Rig::new();
    let volume = rig.lease().volume_id;
    let permit = rig.index.begin_cleanup(volume).unwrap();
    let scans = rig.count("SELECT COUNT(*) FROM scans");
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
                running: JobKind::Cleanup,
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
    assert_eq!(rig.fs.calls(), calls, "no filesystem operation at all");
    drop(permit);
}

#[test]
fn cleanups_of_different_volumes_do_not_block_each_other() {
    let rig = Rig::new();
    let first = rig.lease().volume_id;
    let other = VolumeId(first.0 + 1000);
    let a = rig.index.begin_cleanup(first).unwrap();
    let b = rig.index.begin_cleanup(other).unwrap();
    assert_eq!(a.volume_id(), first);
    assert_eq!(b.volume_id(), other);
}

#[test]
fn a_session_shares_the_cleanup_lock_of_its_index() {
    let rig = Rig::new();
    let volume = rig.lease().volume_id;
    let session = rig.index.session().unwrap();
    let _held = session.begin_cleanup(volume).unwrap();
    assert!(matches!(
        rig.index.begin_cleanup(volume),
        Err(Error::VolumeBusy { .. })
    ));
}

#[test]
fn the_permit_is_released_when_the_cleanup_panics() {
    let rig = Rig::new();
    let volume = rig.lease().volume_id;
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _permit = rig.index.begin_cleanup(volume).unwrap();
        panic!("cleanup failed");
    }));
    assert!(outcome.is_err());
    assert_eq!(rig.index.jobs().running(volume), None);
    drop(rig.index.begin_cleanup(volume).unwrap());
}
