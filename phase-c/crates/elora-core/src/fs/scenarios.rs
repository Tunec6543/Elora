//! Scenarios that run the scanner, the duplicate finder and the volume sample check
//! over the fake filesystem.
//!
//! Two kinds of test live here:
//! - plain behaviour tests (equivalence with the real filesystem, hard links, unreadable
//!   directories, remounts, a device that is replaced);
//! - tests for a device that is pulled during a scan or a sample check (A2 step 3), and
//!   `current_behavior_*` tests that pin what the code does TODAY when a read hangs. The latter
//!   document a gap that a later A2 step closes and is meant to be rewritten there.
//!
//! None of these tests depends on the operating system, so they run the same on Linux
//! and on Windows.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::fake::{DeviceId, ErrorSpec, FakeFs, Op, Rule};
use crate::Error;
use crate::duplicates::{DuplicateOptions, DuplicateReport, DuplicateStats};
use crate::index::{Index, SampleCheck};
use crate::lease_guard::{LeaseVerdict, ScanGuard, UncheckedLease};
use crate::progress::{CancelToken, NoProgress};
use crate::scan::{ChangeCounts, ScanOptions, ScanProgress, ScanSummary};
use crate::testutil::{TempDir, test_lease};
use crate::volume::VolumeId;
use crate::volume::registry::VolumeLease;

/// A fake device mounted at `/m/usb`, with an index that reads it.
struct Rig {
    fs: FakeFs,
    device: DeviceId,
    mount: PathBuf,
    index: Index,
}

impl Rig {
    fn new() -> Self {
        let fs = FakeFs::new();
        let device = fs.add_device();
        let mount = PathBuf::from("/m/usb");
        fs.mount(device, &mount);
        let mut index = Index::open_in_memory().unwrap();
        index.set_fs(Arc::new(fs.clone()));
        Self {
            fs,
            device,
            mount,
            index,
        }
    }

    fn put(&self, relative: &str, content: &[u8]) {
        self.fs.write(self.mount.join(relative), content);
    }

    fn put_sized(&self, relative: &str, size: usize) {
        self.put(relative, &vec![0_u8; size]);
    }

    fn lease(&self) -> VolumeLease {
        test_lease(&self.index, &self.mount)
    }

    fn scan_with(&mut self, threads: usize) -> crate::Result<ScanSummary> {
        let lease = self.lease();
        let options = ScanOptions {
            threads,
            ..ScanOptions::default()
        };
        self.index.scan(
            &lease,
            Path::new(""),
            &options,
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
    }

    fn scan(&mut self) -> crate::Result<ScanSummary> {
        self.scan_with(2)
    }

    fn count(&self, sql: &str) -> i64 {
        self.index
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

/// Same shape as the tree of the scan tests: 5 files, 40 bytes, 4 directories.
fn put_sample_tree(rig: &Rig) {
    rig.put_sized("photo.PNG", 20);
    rig.put_sized("projects/app.rs", 10);
    rig.put_sized("projects/notes.txt", 5);
    rig.put_sized("projects/deep/summary.TXT", 2);
    rig.put_sized(".hidden", 3);
    rig.fs.mkdir(rig.mount.join("empty"));
}

fn slashed(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

type Normalized = (
    Vec<(u64, String, Vec<(String, Vec<String>)>)>,
    DuplicateStats,
    Vec<(String, String)>,
);

/// A duplicate report with paths made relative to `base`, for comparing two volumes.
fn normalize(report: &DuplicateReport, base: &Path) -> Normalized {
    let groups = report
        .groups
        .iter()
        .map(|group| {
            let files = group
                .files
                .iter()
                .map(|file| {
                    let linked = file
                        .also_linked
                        .iter()
                        .map(|path| slashed(path, base))
                        .collect();
                    (slashed(&file.path, base), linked)
                })
                .collect();
            (group.size, group.hash.clone(), files)
        })
        .collect();
    let skipped = report
        .skipped
        .iter()
        .map(|(path, reason)| (slashed(path, base), reason.clone()))
        .collect();
    (groups, report.stats, skipped)
}

fn duplicate_options() -> DuplicateOptions {
    DuplicateOptions {
        min_size: 1,
        threads: 2,
    }
}

fn find_duplicates(rig: &Rig, root_id: i64) -> DuplicateReport {
    rig.index
        .find_duplicates(
            &rig.lease(),
            root_id,
            &duplicate_options(),
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap()
}

fn duplicate_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut large_a = vec![7_u8; 40_000];
    let mut large_b = vec![7_u8; 40_000];
    large_a[20_000] = 1;
    large_b[20_000] = 2;
    vec![
        ("a/small1.txt", vec![1; 1000]),
        ("b/small2.txt", vec![1; 1000]),
        ("c/small_other.txt", vec![2; 1000]),
        ("a/large_a.bin", large_a),
        ("b/large_b.bin", large_b),
        ("a/big.bin", vec![9; 100_000]),
        ("b/big_copy.bin", vec![9; 100_000]),
        ("c/big_third.bin", vec![9; 100_000]),
        ("c/unique.bin", vec![3; 777]),
    ]
}

// ---- equivalence with the real filesystem ----

#[test]
fn a_scan_over_the_fake_gives_the_same_result_as_a_scan_over_the_real_filesystem() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let fake_summary = rig.scan().unwrap();

    let dir = TempDir::new("fs-equivalence");
    dir.write("photo.PNG", 20);
    dir.write("projects/app.rs", 10);
    dir.write("projects/notes.txt", 5);
    dir.write("projects/deep/summary.TXT", 2);
    dir.write(".hidden", 3);
    std::fs::create_dir_all(dir.path("empty")).unwrap();
    let mut real_index = Index::open_in_memory().unwrap();
    let lease = test_lease(&real_index, &dir.0);
    let real_summary = real_index
        .scan(
            &lease,
            Path::new(""),
            &ScanOptions {
                threads: 2,
                ..ScanOptions::default()
            },
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();

    let key = |summary: &ScanSummary| {
        (
            summary.first_scan,
            summary.files,
            summary.dirs,
            summary.total_bytes,
            summary.skipped_dirs,
            summary.skipped_files,
            summary.changes,
        )
    };
    assert_eq!(key(&fake_summary), key(&real_summary));
    assert_eq!(
        rig.index.largest_files(fake_summary.root_id, 10).unwrap(),
        real_index.largest_files(real_summary.root_id, 10).unwrap()
    );
}

#[test]
fn a_duplicate_search_over_the_fake_gives_the_same_report_as_over_the_real_filesystem() {
    let mut rig = Rig::new();
    let dir = TempDir::new("fs-dup-equivalence");
    for (relative, content) in duplicate_files() {
        rig.put(relative, &content);
        dir.write(relative, 0);
        std::fs::write(dir.path(relative), &content).unwrap();
    }
    let summary = rig.scan().unwrap();
    let fake_report = find_duplicates(&rig, summary.root_id);

    let mut real_index = Index::open_in_memory().unwrap();
    let lease = test_lease(&real_index, &dir.0);
    let real_summary = real_index
        .scan(
            &lease,
            Path::new(""),
            &ScanOptions::default(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();
    let real_report = real_index
        .find_duplicates(
            &lease,
            real_summary.root_id,
            &duplicate_options(),
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();

    assert!(!fake_report.groups.is_empty());
    assert_eq!(
        normalize(&fake_report, &rig.mount),
        normalize(&real_report, &dir.0)
    );
}

#[test]
fn a_rescan_over_the_fake_reports_added_modified_and_removed_files() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.scan().unwrap();

    rig.fs.remove(rig.mount.join(".hidden"));
    rig.put_sized("new.txt", 4);
    rig.fs
        .write_at(rig.mount.join("photo.PNG"), &[0_u8; 21], 1_800_000_000);
    let second = rig.scan().unwrap();

    assert_eq!(
        second.changes,
        ChangeCounts {
            added: 1,
            removed: 1,
            modified: 1
        }
    );
    assert_eq!((second.files, second.total_bytes), (5, 40 - 3 + 4 + 1));
}

// ---- links, junctions and unreadable entries (the logic of the Unix-only real-fs tests) ----

#[test]
fn symbolic_links_and_junctions_are_neither_followed_nor_counted() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.fs.symlink(rig.mount.join("link_to_dir"));
    rig.fs.symlink(rig.mount.join("link_to_file"));
    // A junction with content behind it: the scanner must not descend into it.
    rig.fs.junction(rig.mount.join("junction"));
    rig.put_sized("junction/behind.bin", 999);

    let summary = rig.scan().unwrap();
    assert_eq!(summary.files, 5);
    assert_eq!(summary.dirs, 4);
    assert_eq!(summary.total_bytes, 40);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name LIKE 'link_to%' OR name = 'junction'"),
        0
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'behind.bin'"),
        0
    );
}

#[test]
fn an_unreadable_directory_is_counted_and_reported_with_its_path() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.put_sized("locked/secret.txt", 1);
    rig.fs.inject(
        Rule::fail(ErrorSpec::ACCESS_DENIED)
            .op(Op::ReadDir)
            .under(rig.mount.join("locked")),
    );

    let summary = rig.scan().unwrap();
    assert_eq!(summary.skipped_dirs, 1);
    assert_eq!(summary.skipped_paths.len(), 1);
    assert_eq!(summary.skipped_paths[0].0, rig.mount.join("locked"));
    assert_eq!(summary.files, 5);
}

#[test]
fn an_unreadable_directory_keeps_its_stored_rows_and_totals_on_a_rescan() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.scan().unwrap();

    rig.fs.inject(
        Rule::fail(ErrorSpec::ACCESS_DENIED)
            .op(Op::ReadDir)
            .under(rig.mount.join("projects")),
    );
    let second = rig.scan().unwrap();

    assert_eq!(second.skipped_dirs, 1);
    assert_eq!(
        second.changes,
        ChangeCounts::default(),
        "unreadable is not removed"
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"),
        1
    );
    assert_eq!((second.files, second.total_bytes), (5, 40));
}

// ---- hard links and unreadable files in the duplicate finder ----

#[test]
fn hard_links_are_merged_and_not_counted_as_reclaimable() {
    let mut rig = Rig::new();
    rig.put("a/original.bin", &[7; 3000]);
    rig.fs.hard_link(
        rig.mount.join("a/original.bin"),
        rig.mount.join("b/link.bin"),
    );
    rig.put("c/copy.bin", &[7; 3000]);
    let summary = rig.scan().unwrap();

    let report = find_duplicates(&rig, summary.root_id);
    assert_eq!(report.groups.len(), 1);
    let group = &report.groups[0];
    assert_eq!(group.files.len(), 2, "two physical copies");
    assert_eq!(slashed(&group.files[0].path, &rig.mount), "a/original.bin");
    assert_eq!(
        group.files[0]
            .also_linked
            .iter()
            .map(|path| slashed(path, &rig.mount))
            .collect::<Vec<_>>(),
        vec!["b/link.bin"]
    );
    assert_eq!(report.stats.hard_link_aliases, 1);
    assert_eq!(report.reclaimable_bytes(), 3000);
}

#[test]
fn a_file_that_cannot_be_opened_is_counted_and_listed_instead_of_grouped() {
    let mut rig = Rig::new();
    rig.put("a.bin", &[5; 2000]);
    rig.put("b.bin", &[5; 2000]);
    rig.put("c.bin", &[5; 2000]);
    let summary = rig.scan().unwrap();
    rig.fs.inject(
        Rule::fail(ErrorSpec::ACCESS_DENIED)
            .op(Op::Open)
            .under(rig.mount.join("c.bin")),
    );

    let report = find_duplicates(&rig, summary.root_id);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].files.len(), 2);
    assert_eq!(report.stats.unreadable, 1);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].0, rig.mount.join("c.bin"));
}

// ---- remounts, replaced devices and the sample check ----

fn put_numbered_files(rig: &Rig, count: usize) {
    for number in 0..count {
        rig.put_sized(&format!("dir{}/file{number}.bin", number % 3), 100 + number);
    }
}

fn sample_of(rig: &Rig, volume: VolumeId, mount: &Path) -> SampleCheck {
    rig.index.verify_volume_sample(volume, mount).unwrap()
}

#[test]
fn the_sample_check_tells_a_replaced_device_from_the_indexed_one() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    let summary = rig.scan().unwrap();
    let volume = summary.volume_id;
    assert!(matches!(
        sample_of(&rig, volume, &rig.mount),
        SampleCheck::Confirmed { .. }
    ));

    // Another stick appears under the same letter.
    let other = rig.fs.add_device();
    rig.fs.unmount(&rig.mount);
    rig.fs.mount(other, &rig.mount);
    for number in 0..12 {
        rig.put_sized(&format!("other/data{number}.dat"), 5000 + number);
    }
    assert!(sample_of(&rig, volume, &rig.mount).is_mismatch());

    // The original comes back.
    rig.fs.unmount(&rig.mount);
    rig.fs.mount(rig.device, &rig.mount);
    assert!(matches!(
        sample_of(&rig, volume, &rig.mount),
        SampleCheck::Confirmed { .. }
    ));
}

#[test]
fn a_volume_that_reappears_at_another_mount_point_is_rescanned_without_changes() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    let first = rig.scan().unwrap();

    rig.fs.unmount(&rig.mount);
    let new_mount = PathBuf::from("/m/renamed");
    rig.fs.mount(rig.device, &new_mount);
    let lease = VolumeLease::new(first.volume_id, new_mount, 2);
    let second = rig
        .index
        .scan(
            &lease,
            Path::new(""),
            &ScanOptions::default(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
        .unwrap();

    assert!(!second.first_scan);
    assert_eq!(second.changes, ChangeCounts::default());
    assert_eq!(
        (second.files, second.total_bytes),
        (first.files, first.total_bytes)
    );
}

// ---- a device that is pulled during a scan or a sample check (A2 step 3) ----

impl Rig {
    /// Marks the volume as connected in the index, so that "taken offline" can be observed.
    fn mark_online(&self) {
        let lease = self.lease();
        self.index
            .test_execute(
                "UPDATE volumes SET online = 1 WHERE id = ?1",
                rusqlite::params![lease.volume_id.0],
            )
            .unwrap();
    }

    fn volume_online(&self) -> bool {
        self.count("SELECT online FROM volumes") == 1
    }

    /// Status and interrupt reason of the most recent scan.
    fn last_scan(&self) -> (String, Option<String>) {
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
    fn index_state(&self) -> (i64, i64, i64, i64) {
        (
            self.count("SELECT COUNT(*) FROM entries"),
            self.count("SELECT COUNT(*) FROM changes"),
            self.count("SELECT index_generation FROM volumes"),
            self.count("SELECT COALESCE(last_scan_id, 0) FROM volumes"),
        )
    }
}

/// Six directories with two files each.
fn put_six_directories(rig: &Rig) {
    for directory in 0..6 {
        rig.put_sized(&format!("d{directory}/a.bin"), 10);
        rig.put_sized(&format!("d{directory}/b.bin"), 10);
    }
}

fn lost_volume(error: Error) -> i64 {
    match error {
        Error::DeviceLost { volume_id } => volume_id,
        other => panic!("expected DeviceLost, got {other:?}"),
    }
}

#[test]
fn a_device_gone_before_a_rescan_is_a_lost_device_and_changes_nothing() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");
    let state_before = rig.index_state();

    rig.fs.disconnect(rig.device);
    let error = rig.scan().unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans"),
        scans_before,
        "no scan row was created"
    );
    assert_eq!(rig.index_state(), state_before);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE is_dir = 0"),
        12
    );
}

#[test]
fn a_device_pulled_during_the_sample_check_is_a_lost_device_not_a_different_one() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");
    let state_before = rig.index_state();

    // The first `symlink_metadata` is the root check; the next ones are the sample check.
    rig.fs
        .inject(Rule::disconnect(rig.device).op(Op::Metadata).skip(1));
    let error = rig.scan().unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans"),
        scans_before,
        "no scan row before the scan starts"
    );
    assert_eq!(rig.index_state(), state_before);
}

#[test]
fn a_device_pulled_during_the_first_scan_interrupts_it_and_leaves_no_index() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.mark_online();
    // One worker, so the order of calls is fixed: root check (1), root listing (2..8),
    // then one directory at a time (3 calls each). Pull the device inside the second directory.
    rig.fs.inject(Rule::disconnect(rig.device).from_call(13));

    let error = rig.scan_with(1).unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries"),
        0,
        "no partial index"
    );
    assert_eq!(rig.count("SELECT index_generation FROM volumes"), 0);
    assert!(!rig.volume_online(), "the volume is offline in the index");
}

#[test]
fn a_device_pulled_during_a_rescan_keeps_the_previous_index_and_its_history() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.scan_with(1).unwrap();
    rig.put_sized("d0/new.bin", 7); // a change a completed rescan would record
    rig.mark_online();
    let state_before = rig.index_state();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");

    // The first directory read is the root listing; the second one pulls the device.
    rig.fs
        .inject(Rule::disconnect(rig.device).op(Op::ReadDir).skip(1));
    let error = rig.scan_with(1).unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans_before + 1);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(
        rig.index_state(),
        state_before,
        "entries, changes, generation and last scan are unchanged"
    );
    assert!(!rig.volume_online());
}

/// Three directory reads after the root fail with a suspect error (EIO / ERROR_IO_DEVICE).
fn inject_three_suspect_reads(rig: &Rig) {
    rig.fs.inject(
        Rule::fail(ErrorSpec::IO_ERROR)
            .op(Op::ReadDir)
            .skip(1)
            .times(3),
    );
}

#[test]
fn three_suspect_errors_and_a_failing_probe_interrupt_the_scan() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.mark_online();
    inject_three_suspect_reads(&rig);
    // Metadata call 1 is the root check; call 2 is the re-probe of the scan root.
    rig.fs
        .inject(Rule::fail(ErrorSpec::DEVICE_GONE).op(Op::Metadata).skip(1));

    let error = rig.scan_with(1).unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries"), 0);
    assert!(!rig.volume_online());
}

#[test]
fn suspect_errors_with_a_healthy_probe_leave_the_scan_as_it_was_before() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    inject_three_suspect_reads(&rig);

    let summary = rig
        .scan_with(1)
        .expect("the device answers the probe: the scan goes on");

    assert_eq!(
        summary.skipped_dirs, 3,
        "the unreadable directories are skipped and counted"
    );
    assert!(summary.files < 12);
    assert_eq!(rig.last_scan().0, "completed");
}

#[test]
fn not_found_errors_during_a_scan_never_count_toward_device_loss() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    // Far more than the threshold; a probe would find the device gone, so any probe would interrupt the scan.
    rig.fs.inject(
        Rule::fail(ErrorSpec::NOT_FOUND)
            .op(Op::ReadDir)
            .skip(1)
            .times(5),
    );
    rig.fs
        .inject(Rule::fail(ErrorSpec::DEVICE_GONE).op(Op::Metadata).skip(1));

    let summary = rig.scan_with(1).expect("NotFound is not a device error");

    assert_eq!(summary.skipped_dirs, 5);
    assert_eq!(rig.last_scan().0, "completed");
    assert_eq!(
        rig.fs.count(Op::Metadata),
        1,
        "only the root check: no probe was made"
    );
}

/// The first `symlink_metadata` is the root check, the next twelve are the sample check, and the
/// re-probe (after three suspect errors) is the fifth. The probe rule comes first so that it
/// counts every call; the suspect rule then fails calls 2 to 4. The probe fails once, with a
/// suspect error too: without a probe, call 5 would be a sample file and the check would go on.
fn inject_suspect_sample_errors(rig: &Rig, probe_fails: bool) {
    if probe_fails {
        rig.fs.inject(
            Rule::fail(ErrorSpec::IO_ERROR)
                .op(Op::Metadata)
                .skip(4)
                .times(1),
        );
    }
    rig.fs.inject(
        Rule::fail(ErrorSpec::IO_ERROR)
            .op(Op::Metadata)
            .skip(1)
            .times(3),
    );
}

#[test]
fn suspect_errors_in_the_sample_check_with_a_failing_probe_are_a_lost_device() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");
    let state_before = rig.index_state();

    inject_suspect_sample_errors(&rig, true);
    let error = rig.scan().unwrap_err();

    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans_before);
    assert_eq!(rig.index_state(), state_before);
}

#[test]
fn suspect_errors_in_the_sample_check_with_a_healthy_probe_behave_as_before() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();

    inject_suspect_sample_errors(&rig, false);
    // Three of the twelve sampled files could not be looked up; nine match, so the volume is the same one.
    let summary = rig.scan().expect("the device answered the probe");

    assert_eq!(summary.files, 12);
    assert_eq!(rig.last_scan().0, "completed");
}
// ---- a directory read that does not return (A2 step 4) ----
//
// The fake blocks the read of `projects` until the test's guard is released. Timeouts are short
// so that the monitor reacts within a fraction of a second.

fn quick_options(threads: usize) -> ScanOptions {
    ScanOptions {
        threads,
        read_timeout: Duration::from_millis(100),
        hang_cap: Duration::from_millis(1500),
        probe_timeout: Duration::from_secs(1),
        ..ScanOptions::default()
    }
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    condition()
}

impl Rig {
    fn scan_opts(
        &mut self,
        options: &ScanOptions,
        cancel: &CancelToken,
    ) -> crate::Result<ScanSummary> {
        let lease = self.lease();
        self.index.scan(
            &lease,
            Path::new(""),
            options,
            &NoProgress,
            cancel,
            &UncheckedLease,
        )
    }

    /// Blocks every `symlink_metadata` call after the root check (so: the device probes) until the
    /// returned guard is released or dropped.
    fn hang_probes(&self) -> super::fake::HangGuard {
        let (rule, guard) = Rule::hang();
        self.fs.inject(rule.op(Op::Metadata).skip(1));
        guard
    }

    /// Blocks every read of `projects` until the returned guard is released or dropped.
    fn hang_projects(&self) -> super::fake::HangGuard {
        let (rule, guard) = Rule::hang();
        self.fs
            .inject(rule.op(Op::ReadDir).under(self.mount.join("projects")));
        guard
    }
}

#[test]
fn a_slow_read_on_a_healthy_device_is_probed_once_and_waited_for() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let guard = rig.hang_projects();
    let options = quick_options(2);

    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(
                guard.wait_until_blocked(1, Duration::from_secs(10)),
                "a worker is stuck in the read"
            );
            std::thread::sleep(Duration::from_millis(400)); // well past read_timeout, before hang_cap
            guard.release();
        });
        rig.scan_opts(&options, &CancelToken::new())
    });

    let summary = result.expect("the device answered the probe: the scan waited and completed");
    assert_eq!(
        (summary.files, summary.total_bytes),
        (5, 40),
        "same result as a healthy scan"
    );
    assert_eq!(rig.last_scan().0, "completed");
    assert_eq!(
        rig.fs.count(Op::Metadata),
        2,
        "the root check and exactly one probe"
    );
    assert_eq!(rig.index.abandoned_workers(), 0);
}

#[test]
fn a_hung_read_on_a_lost_device_interrupts_the_scan_and_abandons_the_worker() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.scan_with(1).unwrap();
    rig.put_sized("projects/new.rs", 7);
    rig.mark_online();
    let state_before = rig.index_state();
    let guard = rig.hang_projects();
    let (fs, device) = (rig.fs.clone(), rig.device);
    // hang_cap is far away: only the immediate re-probe at read_timeout can end this scan early.
    let options = ScanOptions {
        hang_cap: Duration::from_secs(4),
        ..quick_options(1)
    };

    let started = std::time::Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(guard.wait_until_blocked(1, Duration::from_secs(10)));
            fs.disconnect(device); // the next probe finds the device gone
        });
        rig.scan_opts(&options, &CancelToken::new())
    });
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "one read past read_timeout probed at once"
    );

    assert_eq!(lost_volume(result.unwrap_err()), rig.lease().volume_id.0);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(
        rig.index_state(),
        state_before,
        "the previous index is untouched"
    );
    assert!(!rig.volume_online());
    assert_eq!(
        rig.index.abandoned_workers(),
        1,
        "the stuck worker was abandoned"
    );

    guard.release(); // the OS call finally returns
    assert!(
        wait_until(Duration::from_secs(5), || rig.index.abandoned_workers()
            == 0),
        "the thread exited"
    );
}

#[test]
fn a_read_that_outlasts_hang_cap_on_a_healthy_device_fails_with_a_timeout_not_a_lost_device() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let guard = rig.hang_projects();
    let options = ScanOptions {
        hang_cap: Duration::from_millis(600),
        ..quick_options(1)
    };

    let started = std::time::Instant::now();
    let error = rig.scan_opts(&options, &CancelToken::new()).unwrap_err();

    match &error {
        Error::Io { path, source } => {
            assert_eq!(source.kind(), std::io::ErrorKind::TimedOut);
            assert!(
                path.as_deref()
                    .is_some_and(|path| path.ends_with("projects"))
            );
        }
        other => panic!("expected a timeout Io error, got {other:?}"),
    }
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(rig.last_scan(), ("failed".to_string(), None));
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries"),
        0,
        "no partial index"
    );
    assert!(
        rig.fs.count(Op::Metadata) >= 3,
        "root check, the read_timeout probe and the final probe"
    );
    assert_eq!(rig.index.abandoned_workers(), 1);

    guard.release();
    assert!(wait_until(Duration::from_secs(5), || rig
        .index
        .abandoned_workers()
        == 0));
}

#[test]
fn cancellation_returns_promptly_while_a_read_is_still_blocked() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let guard = rig.hang_projects();
    let cancel = CancelToken::new();
    // Default read_timeout and hang_cap (30 s and 120 s): only the cancellation can end this scan.
    let options = ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    };

    let started = std::time::Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(guard.wait_until_blocked(1, Duration::from_secs(10)));
            std::thread::sleep(Duration::from_millis(50));
            cancel.cancel();
        });
        rig.scan_opts(&options, &cancel)
    });

    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "did not wait for the blocked read"
    );
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(
        rig.index.abandoned_workers(),
        1,
        "the blocked call itself was not terminated"
    );

    guard.release();
    assert!(wait_until(Duration::from_secs(5), || rig
        .index
        .abandoned_workers()
        == 0));
}

#[test]
fn cancelling_while_a_probe_is_blocked_returns_promptly_and_counts_both_stuck_threads() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let read_guard = rig.hang_projects();
    let probe_guard = rig.hang_probes();
    let cancel = CancelToken::new();
    // The read passes read_timeout after 100 ms and the re-probe then blocks. probe_timeout and hang_cap
    // are far away: only the cancellation can end this scan early.
    let options = ScanOptions {
        probe_timeout: Duration::from_secs(60),
        hang_cap: Duration::from_secs(60),
        ..quick_options(1)
    };

    let started = std::time::Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            // The probe call is blocked in the OS: only now is the cancellation sent.
            assert!(probe_guard.wait_until_blocked(1, Duration::from_secs(10)));
            cancel.cancel();
        });
        rig.scan_opts(&options, &cancel)
    });

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "did not wait for the probe call"
    );
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(
        rig.index.abandoned_workers(),
        2,
        "the stuck worker and the stuck probe thread"
    );

    read_guard.release();
    probe_guard.release();
    assert!(wait_until(Duration::from_secs(5), || rig
        .index
        .abandoned_workers()
        == 0));
}

#[test]
fn a_probe_that_never_returns_is_counted_and_repeated_scans_are_bounded_by_the_cap() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.index.set_max_abandoned_workers(2); // one worker plus one probe thread
    let read_guard = rig.hang_projects();
    let probe_guard = rig.hang_probes();
    let options = ScanOptions {
        probe_timeout: Duration::from_millis(150),
        hang_cap: Duration::from_secs(60),
        ..quick_options(1)
    };

    // The probe call blocks and times out: the loss is confirmed, and both stuck threads are abandoned.
    let error = rig.scan_opts(&options, &CancelToken::new()).unwrap_err();
    assert_eq!(lost_volume(error), rig.lease().volume_id.0);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
    assert_eq!(rig.index.abandoned_workers(), 2);

    // Scanning again does not pile up more threads: the cap is reached, so the scan is refused.
    let scans = rig.count("SELECT COUNT(*) FROM scans");
    let refused = rig.scan_opts(&options, &CancelToken::new()).unwrap_err();
    assert!(
        refused.to_string().contains("scan not started"),
        "{refused}"
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans"),
        scans,
        "no scan row"
    );
    assert_eq!(rig.index.abandoned_workers(), 2, "nothing was added");

    read_guard.release();
    probe_guard.release();
    assert!(wait_until(Duration::from_secs(5), || rig
        .index
        .abandoned_workers()
        == 0));
}

#[test]
fn abandoned_threads_are_capped_and_a_refused_scan_writes_nothing() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.index.set_max_abandoned_workers(2);
    let scans = rig.count("SELECT COUNT(*) FROM scans");

    // Two workers plus a probe thread could be abandoned: 3 > 2, refused before anything is written.
    let refused = rig
        .scan_opts(&quick_options(2), &CancelToken::new())
        .unwrap_err();
    assert!(
        matches!(refused, Error::Io { path: None, .. }),
        "{refused:?}"
    );
    assert!(
        refused.to_string().contains("scan not started"),
        "{refused}"
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans);

    // One worker plus a probe thread fit. The cancelled scan abandons its stuck worker (1 of 2 slots).
    let guard = rig.hang_projects();
    let cancel = CancelToken::new();
    let options = ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    };
    let first = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(guard.wait_until_blocked(1, Duration::from_secs(10)));
            cancel.cancel();
        });
        rig.scan_opts(&options, &cancel)
    });
    assert!(matches!(first, Err(Error::Cancelled)));
    assert_eq!(rig.index.abandoned_workers(), 1);

    // 1 live + 2 needed > 2: refused again, nothing written.
    let scans = rig.count("SELECT COUNT(*) FROM scans");
    let entries = rig.count("SELECT COUNT(*) FROM entries");
    let refused = rig
        .scan_opts(&quick_options(1), &CancelToken::new())
        .unwrap_err();
    assert!(
        refused.to_string().contains("scan not started"),
        "{refused}"
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM scans"),
        scans,
        "no scan row"
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries"), entries);

    // Once the stuck thread has exited, the capacity is back.
    guard.release();
    assert!(wait_until(Duration::from_secs(5), || rig
        .index
        .abandoned_workers()
        == 0));
    let summary = rig
        .scan_opts(&quick_options(1), &CancelToken::new())
        .expect("capacity is back");
    assert_eq!((summary.files, summary.total_bytes), (5, 40));
}

// ---- the lease is validated once, before the stage is completed (A2 step 5, moved by A3.3a) ----

impl Rig {
    fn scan_guarded(
        &mut self,
        threads: usize,
        guard: &dyn ScanGuard,
    ) -> crate::Result<ScanSummary> {
        let lease = self.lease();
        let options = ScanOptions {
            threads,
            ..ScanOptions::default()
        };
        self.index.scan(
            &lease,
            Path::new(""),
            &options,
            &NoProgress,
            &CancelToken::new(),
            guard,
        )
    }
}

fn stale(_: &VolumeLease) -> LeaseVerdict {
    LeaseVerdict::Stale
}

fn identity_changed(_: &VolumeLease) -> LeaseVerdict {
    LeaseVerdict::IdentityChanged
}

#[test]
fn a_stale_lease_at_completion_interrupts_a_first_scan_and_leaves_no_index() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.mark_online();

    let error = rig.scan_guarded(1, &stale).unwrap_err();

    let volume_id = rig.lease().volume_id.0;
    assert!(
        matches!(error, Error::LeaseStale { volume_id: id } if id == volume_id),
        "{error:?}"
    );
    // The scan transaction was rolled back, and the interruption was recorded afterwards, on its own.
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("lease_stale".to_string()))
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries"),
        0,
        "no partial index"
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM changes"), 0);
    assert_eq!(rig.count("SELECT index_generation FROM volumes"), 0);
    assert!(
        rig.volume_online(),
        "the registry owns the online state: a stale lease leaves it alone"
    );
}

#[test]
fn a_stale_lease_at_completion_keeps_the_previous_index_on_a_rescan() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.scan_with(1).unwrap();
    rig.put_sized("d0/new.bin", 7); // a change a completed rescan would record
    rig.mark_online();
    let state_before = rig.index_state();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");

    let error = rig.scan_guarded(1, &stale).unwrap_err();

    assert!(matches!(error, Error::LeaseStale { .. }), "{error:?}");
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans_before + 1);
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("lease_stale".to_string()))
    );
    assert_eq!(
        rig.index_state(),
        state_before,
        "entries, changes, generation and last scan are unchanged"
    );
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries WHERE name = 'new.bin'"),
        0
    );
    assert!(rig.volume_online());
}

#[test]
fn a_changed_identity_at_completion_interrupts_the_scan_with_its_own_reason() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.scan_with(1).unwrap();
    rig.put_sized("d0/new.bin", 7);
    rig.mark_online();
    let state_before = rig.index_state();

    let error = rig.scan_guarded(1, &identity_changed).unwrap_err();

    let volume_id = rig.lease().volume_id.0;
    assert!(
        matches!(error, Error::IdentityChanged { volume_id: id } if id == volume_id),
        "{error:?}"
    );
    assert_eq!(
        rig.last_scan(),
        (
            "interrupted".to_string(),
            Some("identity_changed".to_string())
        )
    );
    assert_eq!(rig.index_state(), state_before);
    assert!(
        rig.volume_online(),
        "after IdentityChanged the caller resolves the volume with the registry"
    );
}

#[test]
fn a_current_lease_completes_exactly_as_an_unchecked_scan() {
    let current = |_: &VolumeLease| LeaseVerdict::Current;
    let mut guarded = Rig::new();
    put_six_directories(&guarded);
    let mut unchecked = Rig::new();
    put_six_directories(&unchecked);

    let with_guard = guarded.scan_guarded(1, &current).unwrap();
    let without_guard = unchecked.scan_guarded(1, &UncheckedLease).unwrap();

    assert_eq!(
        (
            with_guard.files,
            with_guard.total_bytes,
            with_guard.skipped_dirs
        ),
        (
            without_guard.files,
            without_guard.total_bytes,
            without_guard.skipped_dirs
        )
    );
    assert_eq!((with_guard.files, with_guard.total_bytes), (12, 120));
    assert_eq!(guarded.last_scan(), ("completed".to_string(), None));
    assert_eq!(guarded.index_state(), unchecked.index_state());
    assert_eq!(guarded.count("SELECT index_generation FROM volumes"), 1);
}

#[test]
fn the_guard_is_called_exactly_once_with_the_scans_lease() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    let seen = RefCell::new(Vec::new());
    let guard = |lease: &VolumeLease| {
        seen.borrow_mut().push(lease.clone());
        LeaseVerdict::Current
    };

    rig.scan_guarded(2, &guard).unwrap();

    assert_eq!(*seen.borrow(), vec![rig.lease()]);
}

#[test]
fn the_guard_is_not_called_when_the_device_is_lost() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    rig.fs.inject(Rule::disconnect(rig.device).from_call(13));
    let calls = Cell::new(0);
    let guard = |_: &VolumeLease| {
        calls.set(calls.get() + 1);
        LeaseVerdict::Stale
    };

    let error = rig.scan_guarded(1, &guard).unwrap_err();

    assert!(
        matches!(error, Error::DeviceLost { .. }),
        "device loss wins: {error:?}"
    );
    assert_eq!(
        calls.get(),
        0,
        "a scan that ended early never reaches the guard"
    );
    assert_eq!(
        rig.last_scan(),
        ("interrupted".to_string(), Some("device_lost".to_string()))
    );
}

#[test]
fn a_cancellation_during_the_apply_wins_and_rolls_the_scan_back_after_the_guard_passed() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    // Progress is reported while the completed stage is replayed, i.e. after the guard (A3.3a).
    let sink = move |_: ScanProgress| trigger.cancel();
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

    let lease = rig.lease();
    let result = rig
        .index
        .scan(&lease, Path::new(""), &options, &sink, &cancel, &guard);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(calls.get(), 1, "the guard is asked before the apply starts");
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries"), 0);
}

#[test]
fn a_cancellation_that_arrives_while_the_guard_runs_wins_and_rolls_the_scan_back() {
    let mut rig = Rig::new();
    put_six_directories(&rig);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let calls = Cell::new(0);
    // The guard itself cancels the scan and still answers `Current`.
    let guard = |_: &VolumeLease| {
        calls.set(calls.get() + 1);
        trigger.cancel();
        LeaseVerdict::Current
    };
    let options = ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    };

    let lease = rig.lease();
    let result = rig.index.scan(
        &lease,
        Path::new(""),
        &options,
        &NoProgress,
        &cancel,
        &guard,
    );

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(calls.get(), 1, "the scan reached the guard");
    assert_eq!(rig.last_scan().0, "cancelled");
    assert_eq!(
        rig.count("SELECT COUNT(*) FROM entries"),
        0,
        "rolled back: no partial index"
    );
    assert_eq!(rig.count("SELECT COUNT(*) FROM changes"), 0);
    assert_eq!(rig.count("SELECT index_generation FROM volumes"), 0);
    assert_eq!(
        rig.count("SELECT COALESCE(last_scan_id, 0) FROM volumes"),
        0
    );
}
