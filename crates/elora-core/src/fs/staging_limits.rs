//! Staging policy, `StagingFull` and startup recovery of kept stages (A3.5).
//!
//! The staging disk's free space is a test double, so the preflight can be driven to the exact
//! byte; the cap is real (SQLite's `max_page_count`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::fake::FakeFs;
use super::job_locks::second_volume;
use super::stage_cleanup::{Rig, one_thread};
use crate::Error;
use crate::error::StagingLimit;
use crate::index::Index;
use crate::lease_guard::UncheckedLease;
use crate::progress::{CancelToken, NoProgress};
use crate::staging_policy::{FreeSpace, StagingPolicy};
use crate::testutil::{TempDir, test_lease};

#[derive(Debug)]
struct FixedSpace(Option<u64>);

impl FreeSpace for FixedSpace {
    fn available(&self, _: &Path) -> Option<u64> {
        self.0
    }
}

fn policy(min_free_bytes: u64, cap_bytes: u64) -> StagingPolicy {
    StagingPolicy {
        cap_bytes,
        min_free_bytes,
        safety_factor: 2,
    }
}

fn scan(rig: &mut Rig) -> crate::Result<crate::scan::ScanSummary> {
    rig.scan_with(
        &one_thread(),
        &CancelToken::new(),
        &NoProgress,
        &UncheckedLease,
    )
}

/// What a refused or failed scan must leave alone.
fn nothing_written(rig: &Rig, before: (i64, i64, i64, i64), scans: i64, roots: i64) {
    assert_eq!(rig.index_state(), before, "the index is untouched");
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans);
    assert_eq!(rig.count("SELECT COUNT(*) FROM roots"), roots);
    assert_eq!(rig.staged_files(), Vec::<String>::new(), "no stage left");
    assert_eq!(rig.index.jobs().running(rig.lease().volume_id), None);
}

// ---- preflight ----

#[test]
fn a_scan_is_refused_before_it_starts_when_the_staging_disk_is_below_the_minimum() {
    let mut rig = Rig::new();
    let _volume = rig.lease(); // registers the volume, so there is a row to compare
    rig.index.set_staging_policy(policy(1_000_000, 1 << 30));
    rig.index
        .set_free_space(Arc::new(FixedSpace(Some(999_999))));
    let (scans, roots) = (
        rig.count("SELECT COUNT(*) FROM scans"),
        rig.count("SELECT COUNT(*) FROM roots"),
    );
    let before = rig.index_state();

    let error = scan(&mut rig).unwrap_err();

    assert!(
        matches!(
            error,
            Error::StagingFull {
                limit: StagingLimit::FreeSpace {
                    needed_bytes: 1_000_000,
                    available_bytes: 999_999
                },
                ..
            }
        ),
        "{error:?}"
    );
    nothing_written(&rig, before, scans, roots);

    // Exactly the needed space is enough.
    rig.index
        .set_free_space(Arc::new(FixedSpace(Some(1_000_000))));
    assert_eq!(scan(&mut rig).unwrap().files, 12);
}

#[test]
fn the_estimate_of_the_previous_scan_decides_when_it_exceeds_the_minimum() {
    let mut rig = Rig::new();
    scan(&mut rig).unwrap(); // 12 files: 12 x 64 x 2 = 1536 bytes
    rig.put("d0/new.bin", 1);
    rig.index.set_staging_policy(policy(1_000, 1 << 30));
    let before = rig.index_state();
    let (scans, roots) = (
        rig.count("SELECT COUNT(*) FROM scans"),
        rig.count("SELECT COUNT(*) FROM roots"),
    );

    rig.index.set_free_space(Arc::new(FixedSpace(Some(1_535))));
    let error = scan(&mut rig).unwrap_err();
    assert!(
        matches!(
            error,
            Error::StagingFull {
                limit: StagingLimit::FreeSpace {
                    needed_bytes: 1_536,
                    available_bytes: 1_535
                },
                ..
            }
        ),
        "{error:?}"
    );
    nothing_written(&rig, before, scans, roots);

    rig.index.set_free_space(Arc::new(FixedSpace(Some(1_536))));
    assert_eq!(scan(&mut rig).unwrap().files, 13);
}

#[test]
fn a_first_scan_is_estimated_from_the_bytes_the_volume_uses() {
    let mut rig = Rig::new();
    let volume = rig.lease().volume_id;
    // 10 x 64 KiB used: ten entries expected, 10 x 64 x 1 = 640 bytes.
    rig.index
        .record_volume_sample(volume, 64 * 1024 * 10 + 1_000, 1_000)
        .unwrap();
    rig.index.set_staging_policy(StagingPolicy {
        cap_bytes: 1 << 30,
        min_free_bytes: 0,
        safety_factor: 1,
    });

    rig.index.set_free_space(Arc::new(FixedSpace(Some(639))));
    assert!(matches!(
        scan(&mut rig),
        Err(Error::StagingFull {
            limit: StagingLimit::FreeSpace {
                needed_bytes: 640,
                ..
            },
            ..
        })
    ));
    rig.index.set_free_space(Arc::new(FixedSpace(Some(640))));
    assert_eq!(scan(&mut rig).unwrap().files, 12);
}

#[test]
fn free_space_that_cannot_be_told_does_not_stop_a_scan() {
    let mut rig = Rig::new();
    rig.index.set_free_space(Arc::new(FixedSpace(None)));
    assert_eq!(scan(&mut rig).unwrap().files, 12);
}

// ---- cap ----

const SMALL_CAP: u64 = 64 * 1024;

/// A directory too big for a stage of `SMALL_CAP`.
fn put_many(rig: &Rig) {
    for n in 0..3_000 {
        rig.put(&format!("big/file_with_a_longer_name_{n:05}.bin"), 1);
    }
}

#[test]
fn a_stage_that_outgrows_the_cap_ends_the_scan_and_leaves_the_index_as_it_was() {
    let mut rig = Rig::new();
    scan(&mut rig).unwrap();
    rig.index.set_staging_policy(policy(0, SMALL_CAP));
    rig.put("d0/new.bin", 7);
    put_many(&rig);
    let before = rig.index_state();
    let scans = rig.count("SELECT COUNT(*) FROM scans");
    let roots = rig.count("SELECT COUNT(*) FROM roots");

    let error = scan(&mut rig).unwrap_err();

    assert!(
        matches!(
            error,
            Error::StagingFull {
                limit: StagingLimit::Cap {
                    limit_bytes: SMALL_CAP
                },
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("staging_full".to_string()))
    );
    // One scan row more (the interrupted one); the index itself did not move.
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans + 1);
    assert_eq!(rig.count("SELECT COUNT(*) FROM roots"), roots);
    assert_eq!(rig.index_state(), before);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'new.bin'"),
        0
    );
    assert_eq!(rig.staged_files(), Vec::<String>::new());
    assert_eq!(rig.index.jobs().running(rig.lease().volume_id), None);
}

#[test]
fn a_volume_that_fits_is_not_affected_by_one_that_does_not() {
    let mut rig = Rig::new();
    let second = second_volume(&rig);
    rig.index.set_staging_policy(policy(0, SMALL_CAP));
    put_many(&rig);

    assert!(matches!(scan(&mut rig), Err(Error::StagingFull { .. })));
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
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

#[test]
fn a_session_follows_the_cap_of_its_index() {
    let mut rig = Rig::new();
    let lease = rig.lease();
    rig.index.set_staging_policy(policy(0, SMALL_CAP));
    let mut session = rig.index.session().unwrap();
    assert_eq!(session.staging_policy(), policy(0, SMALL_CAP));
    put_many(&rig);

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

    assert!(matches!(error, Error::StagingFull { .. }), "{error:?}");
    assert_eq!(rig.staged_files(), Vec::<String>::new());
}

// ---- location ----

/// A volume whose mount point is a real directory (the files are fake), with staging inside it.
fn world_with_staging_on_the_volume()
-> (TempDir, FakeFs, Index, crate::volume::registry::VolumeLease) {
    let dir = TempDir::new("staging-location");
    let fs = FakeFs::new();
    let device = fs.add_device();
    let mount: PathBuf = dir.path("volume");
    std::fs::create_dir_all(&mount).unwrap();
    fs.mount(device, &mount);
    fs.write(mount.join("data/a.bin"), &[0_u8; 4]);
    let mut index =
        Index::open_with_staging_dir(dir.path("index.db"), mount.join("staging")).unwrap();
    index.set_fs(Arc::new(fs.clone()));
    let lease = test_lease(&index, &mount);
    (dir, fs, index, lease)
}

fn scan_scope(
    index: &mut Index,
    lease: &crate::volume::registry::VolumeLease,
    scope: &str,
) -> crate::Result<crate::scan::ScanSummary> {
    index.scan(
        lease,
        Path::new(scope),
        &one_thread(),
        &NoProgress,
        &CancelToken::new(),
        &UncheckedLease,
    )
}

#[test]
fn staging_inside_the_scanned_directory_is_refused_and_nothing_is_written() {
    let (_dir, _fs, mut index, lease) = world_with_staging_on_the_volume();
    index
        .test_execute("UPDATE volumes SET media = 'ssd'", &[])
        .unwrap();

    // The whole volume is scanned and the staging directory is inside it.
    let error = scan_scope(&mut index, &lease, "").unwrap_err();

    assert!(
        matches!(&error, Error::StagingLocation { reason, .. } if reason.contains("inside the scanned directory")),
        "{error:?}"
    );
    let rows: i64 = index
        .connection()
        .query_row(
            "SELECT (SELECT COUNT(*) FROM scans) + (SELECT COUNT(*) FROM roots)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
    assert!(
        !index.staging_dir().exists(),
        "no stage directory was even created"
    );
}

#[test]
fn staging_on_a_removable_volume_being_scanned_is_refused_but_a_fixed_disk_is_fine() {
    let (_dir, _fs, mut index, lease) = world_with_staging_on_the_volume();
    for media in ["removable", "network", "unknown"] {
        index
            .test_execute(&format!("UPDATE volumes SET media = '{media}'"), &[])
            .unwrap();
        let error = scan_scope(&mut index, &lease, "data").unwrap_err();
        assert!(
            matches!(&error, Error::StagingLocation { reason, .. } if reason.contains("scanned volume")),
            "{media}: {error:?}"
        );
    }
    let rows: i64 = index
        .connection()
        .query_row("SELECT COUNT(*) FROM scans", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0, "every refusal wrote nothing");

    index
        .test_execute("UPDATE volumes SET media = 'hdd'", &[])
        .unwrap();
    assert_eq!(scan_scope(&mut index, &lease, "data").unwrap().files, 1);
}

// ---- recovery of kept stages ----

#[test]
fn a_stage_kept_after_a_database_failure_is_removed_by_the_next_start() {
    let rig = Rig::new();
    let mut rig = rig;
    rig.index
        .test_batch(
            "CREATE TRIGGER refuse_entries BEFORE INSERT ON entries
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END;",
        )
        .unwrap();
    assert!(matches!(scan(&mut rig), Err(Error::Database(_))));
    assert_eq!(rig.staged_files().len(), 1, "the completed stage is kept");
    assert_eq!(rig.last_scan().0, "failed");

    let Rig { index, dir, .. } = rig;
    drop(index);
    let reopened = Index::open_with_staging_dir(dir.path("index.db"), dir.path("staging")).unwrap();

    let left: Vec<_> = std::fs::read_dir(dir.path("staging"))
        .unwrap()
        .flatten()
        .collect();
    assert!(left.is_empty(), "{left:?}");
    drop(reopened);
}
