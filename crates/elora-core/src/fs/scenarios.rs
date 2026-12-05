//! Scenarios that run the scanner, the duplicate finder and the volume sample check
//! over the fake filesystem.
//!
//! Two kinds of test live here:
//! - plain behaviour tests (equivalence with the real filesystem, hard links, unreadable
//!   directories, remounts, a device that is replaced);
//! - `current_behavior_*` tests that pin what the code does TODAY when a device is pulled
//!   or hangs. They document gaps that phase A2 closes and are meant to be rewritten there.
//!
//! None of these tests depends on the operating system, so they run the same on Linux
//! and on Windows.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::fake::{DeviceId, ErrorSpec, FakeFs, Op, Rule};
use crate::Error;
use crate::duplicates::{DuplicateOptions, DuplicateReport, DuplicateStats};
use crate::index::{Index, SampleCheck};
use crate::progress::{CancelToken, NoProgress};
use crate::scan::{ChangeCounts, ScanOptions, ScanSummary};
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
        let options = ScanOptions { threads, ..ScanOptions::default() };
        self.index.scan(&lease, Path::new(""), &options, &NoProgress, &CancelToken::new())
    }

    fn scan(&mut self) -> crate::Result<ScanSummary> {
        self.scan_with(2)
    }

    fn count(&self, sql: &str) -> i64 {
        self.index.connection().query_row(sql, [], |row| row.get(0)).unwrap()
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
    path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/")
}

type Normalized = (Vec<(u64, String, Vec<(String, Vec<String>)>)>, DuplicateStats, Vec<(String, String)>);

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
                    let linked = file.also_linked.iter().map(|path| slashed(path, base)).collect();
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
    DuplicateOptions { min_size: 1, threads: 2 }
}

fn find_duplicates(rig: &Rig, root_id: i64) -> DuplicateReport {
    rig.index
        .find_duplicates(&rig.lease(), root_id, &duplicate_options(), &NoProgress, &CancelToken::new())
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
        .scan(&lease, Path::new(""), &ScanOptions { threads: 2, ..ScanOptions::default() }, &NoProgress, &CancelToken::new())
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
        .scan(&lease, Path::new(""), &ScanOptions::default(), &NoProgress, &CancelToken::new())
        .unwrap();
    let real_report = real_index
        .find_duplicates(&lease, real_summary.root_id, &duplicate_options(), &NoProgress, &CancelToken::new())
        .unwrap();

    assert!(!fake_report.groups.is_empty());
    assert_eq!(normalize(&fake_report, &rig.mount), normalize(&real_report, &dir.0));
}

#[test]
fn a_rescan_over_the_fake_reports_added_modified_and_removed_files() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.scan().unwrap();

    rig.fs.remove(rig.mount.join(".hidden"));
    rig.put_sized("new.txt", 4);
    rig.fs.write_at(rig.mount.join("photo.PNG"), &[0_u8; 21], 1_800_000_000);
    let second = rig.scan().unwrap();

    assert_eq!(second.changes, ChangeCounts { added: 1, removed: 1, modified: 1 });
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
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries WHERE name LIKE 'link_to%' OR name = 'junction'"), 0);
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries WHERE name = 'behind.bin'"), 0);
}

#[test]
fn an_unreadable_directory_is_counted_and_reported_with_its_path() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    rig.put_sized("locked/secret.txt", 1);
    rig.fs
        .inject(Rule::fail(ErrorSpec::ACCESS_DENIED).op(Op::ReadDir).under(rig.mount.join("locked")));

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

    rig.fs
        .inject(Rule::fail(ErrorSpec::ACCESS_DENIED).op(Op::ReadDir).under(rig.mount.join("projects")));
    let second = rig.scan().unwrap();

    assert_eq!(second.skipped_dirs, 1);
    assert_eq!(second.changes, ChangeCounts::default(), "unreadable is not removed");
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"), 1);
    assert_eq!((second.files, second.total_bytes), (5, 40));
}

// ---- hard links and unreadable files in the duplicate finder ----

#[test]
fn hard_links_are_merged_and_not_counted_as_reclaimable() {
    let mut rig = Rig::new();
    rig.put("a/original.bin", &[7; 3000]);
    rig.fs.hard_link(rig.mount.join("a/original.bin"), rig.mount.join("b/link.bin"));
    rig.put("c/copy.bin", &[7; 3000]);
    let summary = rig.scan().unwrap();

    let report = find_duplicates(&rig, summary.root_id);
    assert_eq!(report.groups.len(), 1);
    let group = &report.groups[0];
    assert_eq!(group.files.len(), 2, "two physical copies");
    assert_eq!(slashed(&group.files[0].path, &rig.mount), "a/original.bin");
    assert_eq!(
        group.files[0].also_linked.iter().map(|path| slashed(path, &rig.mount)).collect::<Vec<_>>(),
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
    rig.fs
        .inject(Rule::fail(ErrorSpec::ACCESS_DENIED).op(Op::Open).under(rig.mount.join("c.bin")));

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
    assert!(matches!(sample_of(&rig, volume, &rig.mount), SampleCheck::Confirmed { .. }));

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
    assert!(matches!(sample_of(&rig, volume, &rig.mount), SampleCheck::Confirmed { .. }));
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
        .scan(&lease, Path::new(""), &ScanOptions::default(), &NoProgress, &CancelToken::new())
        .unwrap();

    assert!(!second.first_scan);
    assert_eq!(second.changes, ChangeCounts::default());
    assert_eq!((second.files, second.total_bytes), (first.files, first.total_bytes));
}

// ---- what happens TODAY when a device is pulled or hangs (phase A2 changes these) ----

#[test]
fn current_behavior_a_device_gone_before_a_rescan_fails_early_with_an_io_error_and_changes_nothing() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();
    let scans_before = rig.count("SELECT COUNT(*) FROM scans");

    rig.fs.disconnect(rig.device);
    let error = rig.scan().unwrap_err();

    match error {
        Error::Io { source, .. } => assert_eq!(source.raw_os_error(), Some(19)),
        other => panic!("expected an I/O error, got {other:?}"),
    }
    assert_eq!(rig.count("SELECT COUNT(*) FROM scans"), scans_before);
    assert_eq!(rig.count("SELECT COUNT(*) FROM entries WHERE is_dir = 0"), 12);
}

#[test]
fn current_behavior_a_device_pulled_during_the_sample_check_is_reported_as_a_different_device() {
    let mut rig = Rig::new();
    put_numbered_files(&rig, 12);
    rig.scan().unwrap();

    // The first `symlink_metadata` is the root check; the next ones are the sample check.
    rig.fs.inject(Rule::disconnect(rig.device).op(Op::Metadata).skip(1));
    let error = rig.scan().unwrap_err();

    assert!(
        matches!(error, Error::IdentityMismatch { matched: 0, .. }),
        "today a lost device looks like a replaced one: {error:?}"
    );
}

#[test]
fn current_behavior_a_device_pulled_during_the_first_scan_leaves_a_completed_partial_index() {
    let mut rig = Rig::new();
    for directory in 0..6 {
        rig.put_sized(&format!("d{directory}/a.bin"), 10);
        rig.put_sized(&format!("d{directory}/b.bin"), 10);
    }
    // One worker, so the order of calls is fixed: root check (1), root listing (2..8),
    // then one directory at a time (3 calls each). Pull the device inside the second directory.
    rig.fs.inject(Rule::disconnect(rig.device).from_call(13));

    let summary = rig.scan_with(1).expect("today the scan completes");
    assert!(summary.skipped_dirs + summary.skipped_files > 0, "{summary:?}");
    assert!(summary.files < 12, "a partial index: {} of 12 files", summary.files);
    let status: String = rig
        .index
        .connection()
        .query_row("SELECT status FROM scans WHERE id = ?1", [summary.scan_id], |row| row.get(0))
        .unwrap();
    assert_eq!(status, "completed", "the partial scan is marked completed");
}

#[test]
fn current_behavior_a_hung_directory_read_blocks_the_scan_until_it_is_released() {
    let mut rig = Rig::new();
    put_sample_tree(&rig);
    let (rule, guard) = Rule::hang();
    rig.fs.inject(rule.op(Op::ReadDir).under(rig.mount.join("projects")));

    let lease = rig.lease();
    let mut index = std::mem::replace(&mut rig.index, Index::open_in_memory().unwrap());
    let handle = std::thread::spawn(move || {
        let options = ScanOptions { threads: 2, ..ScanOptions::default() };
        let result = index.scan(&lease, Path::new(""), &options, &NoProgress, &CancelToken::new());
        (index, result)
    });

    assert!(guard.wait_until_blocked(1, Duration::from_secs(10)), "a worker is stuck in the hung read");
    std::thread::sleep(Duration::from_millis(150));
    assert!(!handle.is_finished(), "nothing lets the scan give up on its own");

    guard.release();
    let (_index, result) = handle.join().unwrap();
    let summary = result.unwrap();
    assert_eq!((summary.files, summary.total_bytes), (5, 40));
}
