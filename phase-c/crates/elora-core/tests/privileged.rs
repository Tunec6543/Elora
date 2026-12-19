//! Privileged scenarios on real filesystems and devices (A4b-3).
//!
//! Every test here is `#[ignore]`. They run only on purpose, through
//! `verify/scripts/a4b3_linux_setup.sh` or `verify/scripts/a4b3_windows_setup.ps1`, which create
//! the small filesystems or virtual disks, export the variables below and run
//! `cargo test --test privileged -- --ignored --nocapture --test-threads=1`.
//!
//! There is no skip path: an ignored test that runs without its gate or its resources FAILS with a
//! message, so a run can never pass without having exercised the scenario.
//!
//! Variables:
//! - `ELORA_A4B3_PRIVILEGED=1`: the gate, required by every test.
//! - `ELORA_A4B3_STAGING_DIR`: a directory on a small filesystem (a tmpfs, a small VHD) that the
//!   index uses for staging. Required by the disk-full test.
//! - `ELORA_A4B3_SOURCE_MOUNT`: mount point (or drive root) of a disposable volume the scenario may
//!   fill, scan and detach. Required by the detach test.
//! - `ELORA_A4B3_DETACH_CMD`: shell command that detaches the source volume. Required by the detach
//!   test. It runs inside the scan, right before the directory read number
//!   `ELORA_A4B3_TRIGGER_READ` (default 100) of the single scan worker, so everything the scan reads
//!   afterwards comes from a detached device. It must exit with status 0.
//! - `ELORA_A4B3_REATTACH_CMD` (optional): shell command that brings the volume back. When set, the
//!   test checks that the volume comes back online and that a later scan completes.
//! - `ELORA_A4B3_MODE` (optional): a label for the detach method, printed in the result line.
//! - `ELORA_A4B3_GUARD` (optional): `mount` (default) scans with the guard an application would give,
//!   which refuses a lease whose volume is no longer mounted; `unchecked` scans with no guard at all,
//!   to record what the scanner alone does.
//!
//! Diagnostics are part of the evidence: the disk-full test logs the OS error that ended the filler
//! (`ERROR_DISK_FULL`/`ERROR_HANDLE_DISK_FULL` on Windows, `ENOSPC` on Linux), the bytes written and
//! the free space at every stage, and SQLite's own error on the same full volume; the detach test logs
//! the skipped-path reasons with their raw OS codes, probes the detached volume directly, and proves a
//! real offline -> online transition through `registry.refresh`.
//!
//! The detach scenario records what happened (`A4B3-RESULT` lines) instead of demanding one specific
//! error: what a real device does when it vanishes depends on the OS and on the method. What it
//! always demands is that the previous index survives: no removed rows, no lost entries, a sound
//! database, a generation that moves only with a completed scan.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use elora_core::Error;
use elora_core::device_error::classify_io;
use elora_core::error::StagingLimit;
use elora_core::fs::{FileId, Fs, FsEntry, FsFile, FsMetadata, RealFs};
use elora_core::index::Index;
use elora_core::lease_guard::{LeaseVerdict, ScanGuard, UncheckedLease};
use elora_core::progress::{CancelToken, NoProgress};
use elora_core::scan::{ScanOptions, ScanSummary};
use elora_core::staging_policy::StagingPolicy;
use elora_core::volume::probe::VolumeProbe;
use elora_core::volume::registry::{VolumeEvent, VolumeLease, VolumeRegistry};
use elora_core::volume::{MediaClass, VolumeSnapshot};
use rusqlite::Connection;

#[cfg(test)]
mod support {
    use super::*;

    pub const GATE: &str = "ELORA_A4B3_PRIVILEGED";
    pub const STAGING_DIR: &str = "ELORA_A4B3_STAGING_DIR";
    pub const SOURCE_MOUNT: &str = "ELORA_A4B3_SOURCE_MOUNT";
    pub const DETACH_CMD: &str = "ELORA_A4B3_DETACH_CMD";
    pub const REATTACH_CMD: &str = "ELORA_A4B3_REATTACH_CMD";
    pub const TRIGGER_READ: &str = "ELORA_A4B3_TRIGGER_READ";
    pub const MODE: &str = "ELORA_A4B3_MODE";

    /// Fails unless the explicit gate is set. There is no skipping.
    pub fn require_gate() {
        assert_eq!(
            std::env::var(GATE).as_deref(),
            Ok("1"),
            "this privileged scenario runs only on purpose: set {GATE}=1 (see verify/A4b3_RUNBOOK.md)"
        );
    }

    /// A required variable; a missing one fails the test.
    pub fn required(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| {
            panic!("{name} is required for this scenario (see verify/A4b3_RUNBOOK.md)")
        })
    }

    pub fn result(line: &str) {
        println!("A4B3-RESULT {line}");
    }

    // ---- a scratch directory on the ordinary filesystem ----

    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir()
                .join(format!("elora-a4b3-{label}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn database(&self) -> PathBuf {
            self.0.join("work").join("index.db")
        }

        pub fn open(&self, staging: &Path) -> Index {
            std::fs::create_dir_all(self.0.join("work")).unwrap();
            Index::open_with_staging_dir(self.database(), staging).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ---- what the database holds ----

    #[derive(Debug, PartialEq, Eq)]
    pub struct Snapshot {
        pub entries: i64,
        pub changes: i64,
        pub generation: i64,
        pub completed_scans: i64,
    }

    pub fn count(database: &Path, sql: &str) -> i64 {
        Connection::open(database)
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    pub fn snapshot(database: &Path) -> Snapshot {
        Snapshot {
            entries: count(database, "SELECT COUNT(*) FROM entries"),
            changes: count(database, "SELECT COUNT(*) FROM changes"),
            generation: count(database, "SELECT index_generation FROM volumes"),
            completed_scans: count(
                database,
                "SELECT COUNT(*) FROM scans WHERE status = 'completed'",
            ),
        }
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

    // ---- a volume that is a mount point, and only while it is mounted ----

    /// Whether `mount` is currently a separate filesystem (Unix: its device differs from its
    /// parent's) or a reachable drive root (Windows).
    pub fn mount_present(mount: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let (Ok(own), Some(parent)) = (std::fs::metadata(mount), mount.parent()) else {
                return false;
            };
            std::fs::metadata(parent).is_ok_and(|outer| outer.dev() != own.dev())
        }
        #[cfg(not(unix))]
        {
            std::fs::metadata(mount).is_ok()
        }
    }

    pub struct MountProbe(pub PathBuf);

    impl VolumeProbe for MountProbe {
        fn snapshot(&self) -> elora_core::Result<Vec<VolumeSnapshot>> {
            if !mount_present(&self.0) {
                return Ok(Vec::new());
            }
            Ok(vec![
                VolumeSnapshot::new(&self.0)
                    .with_strong_id("elora-a4b3-source-volume")
                    .with_media(MediaClass::Removable)
                    .with_total_bytes(1 << 26),
            ])
        }
    }

    /// The probe-based guard an application would give: the lease is current only while the
    /// volume is mounted.
    pub fn mount_guard(mount: PathBuf) -> impl Fn(&VolumeLease) -> LeaseVerdict {
        move |_| {
            if mount_present(&mount) {
                LeaseVerdict::Current
            } else {
                LeaseVerdict::Stale
            }
        }
    }

    // ---- shell commands ----

    pub fn run_shell(command: &str) -> io::Result<std::process::Output> {
        #[cfg(unix)]
        {
            Command::new("sh").arg("-c").arg(command).output()
        }
        #[cfg(windows)]
        {
            // `raw_arg`: the command line goes to cmd.exe as written. A normal `arg` would escape
            // its quotes for the C runtime, which cmd.exe does not understand.
            use std::os::windows::process::CommandExt;
            Command::new("cmd").arg("/C").raw_arg(command).output()
        }
    }

    // ---- a real filesystem that detaches the device at a chosen directory read ----

    #[derive(Debug)]
    pub struct DetachingFs {
        pub inner: RealFs,
        pub reads: AtomicUsize,
        pub trigger: usize,
        pub command: String,
        /// `(exit success, output)` of the detach command, once it ran.
        pub ran: Mutex<Option<(bool, String)>>,
    }

    impl Fs for DetachingFs {
        fn read_dir(
            &self,
            path: &Path,
        ) -> io::Result<Box<dyn Iterator<Item = io::Result<FsEntry>>>> {
            if self.reads.fetch_add(1, Ordering::SeqCst) + 1 == self.trigger {
                let outcome = match run_shell(&self.command) {
                    Ok(output) => (
                        output.status.success(),
                        format!(
                            "{} | stdout {} bytes: {} | stderr {} bytes: {}",
                            output.status,
                            output.stdout.len(),
                            ascii(String::from_utf8_lossy(&output.stdout).trim())
                                .chars()
                                .take(160)
                                .collect::<String>(),
                            output.stderr.len(),
                            ascii(String::from_utf8_lossy(&output.stderr).trim())
                                .chars()
                                .take(160)
                                .collect::<String>()
                        ),
                    ),
                    Err(error) => (false, format!("could not start: {error}")),
                };
                *self.ran.lock().unwrap() = Some(outcome);
            }
            self.inner.read_dir(path)
        }

        fn symlink_metadata(&self, path: &Path) -> io::Result<FsMetadata> {
            self.inner.symlink_metadata(path)
        }

        fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
            self.inner.open(path)
        }

        fn file_id(&self, path: &Path) -> io::Result<FileId> {
            self.inner.file_id(path)
        }
    }

    // ---- filling a filesystem ----

    /// Free bytes of the filesystem that holds `path`. Unix: `df` (it names the exact mount; the
    /// sysinfo list can hide a tmpfs and then answer for the root filesystem). Windows: sysinfo, the
    /// disk with the longest mount point that is a prefix of `path` (a drive root).
    pub fn free_space(path: &Path) -> u64 {
        #[cfg(unix)]
        {
            let output = Command::new("df")
                .args(["-B1", "--output=avail"])
                .arg(path)
                .output()
                .expect("df could not start");
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .nth(1)
                .and_then(|line| line.trim().parse::<u64>().ok())
                .unwrap_or_else(|| panic!("cannot read the free space of {}", path.display()))
        }
        #[cfg(not(unix))]
        {
            let disks = sysinfo::Disks::new_with_refreshed_list()
                .expect("sysinfo could not list the disks");
            disks
                .iter()
                .filter(|disk| path.starts_with(disk.mount_point()))
                .max_by_key(|disk| disk.mount_point().as_os_str().len())
                .map(|disk| disk.available_space())
                .unwrap_or_else(|| panic!("cannot read the free space of {}", path.display()))
        }
    }

    /// Whether `code` is the OS error for "the disk is full".
    pub fn is_disk_full_code(code: i32) -> bool {
        // Windows: ERROR_DISK_FULL (112) or ERROR_HANDLE_DISK_FULL (39). Unix: ENOSPC (28).
        #[cfg(windows)]
        {
            code == 112 || code == 39
        }
        #[cfg(not(windows))]
        {
            code == 28
        }
    }

    #[derive(Debug)]
    pub struct FillReport {
        pub written: u64,
        pub kind: io::ErrorKind,
        pub raw_os_error: Option<i32>,
        pub message: String,
    }

    /// Writes `filler` until the filesystem reports that it is full. Any other way out fails the
    /// test: a disk that is not really full must not pass for a full one.
    pub fn fill_until_full(filler: &Path) -> FillReport {
        let mut file = File::create(filler).unwrap();
        let chunk = vec![0_u8; 64 * 1024];
        let mut written: u64 = 0;
        loop {
            match file.write(&chunk) {
                Ok(0) => panic!("a zero-byte write is not a disk-full error ({written} written)"),
                Ok(count) => written += count as u64,
                Err(error) => {
                    let report = FillReport {
                        written,
                        kind: error.kind(),
                        raw_os_error: error.raw_os_error(),
                        message: error.to_string(),
                    };
                    assert_eq!(report.kind, io::ErrorKind::StorageFull, "{report:?}");
                    assert!(
                        report.raw_os_error.is_some_and(is_disk_full_code),
                        "the OS error that ended the fill is not a disk-full code: {report:?}"
                    );
                    return report;
                }
            }
        }
    }

    /// Shrinks the filler so that about `leave` bytes are free again.
    pub fn leave_free(filler: &Path, written: u64, leave: u64) {
        assert!(
            written > leave * 2,
            "the staging filesystem is too small to leave {leave} bytes free ({written} written)"
        );
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(filler)
            .unwrap();
        file.set_len(written - leave).unwrap();
        file.sync_all().unwrap();
    }

    /// SQLite's own answer on a full volume: inserts into a scratch database in `dir` until it
    /// fails, and returns the error chain. The OS error behind it is not visible through SQLite.
    pub fn sqlite_on_full_volume(dir: &Path) -> rusqlite::Error {
        let path = dir.join("a4b3-probe.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE probe (payload BLOB);")
            .unwrap();
        let payload = vec![7_u8; 4096];
        let error = loop {
            if let Err(error) =
                connection.execute("INSERT INTO probe (payload) VALUES (?1)", [&payload])
            {
                break error;
            }
        };
        drop(connection);
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
        error
    }

    /// `text` with everything but printable ASCII replaced, for output of external tools (diskpart,
    /// icacls) that speak the console's OEM code page.
    pub fn ascii(text: &str) -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_graphic() || c == ' ' {
                    c
                } else {
                    '?'
                }
            })
            .collect()
    }

    /// One line about a direct filesystem call: what the OS said, raw, and how Elora classifies it.
    pub fn describe<T>(outcome: &io::Result<T>) -> String {
        match outcome {
            Ok(_) => "Ok".to_owned(),
            Err(error) => format!(
                "Err(kind={:?} os_error={:?} class={:?} message={:?})",
                error.kind(),
                error.raw_os_error(),
                classify_io(error),
                error.to_string()
            ),
        }
    }

    /// The raw OS codes in "(os error N)" texts of skipped directories, counted.
    pub fn skipped_reason_codes(skipped: &[(PathBuf, String)]) -> String {
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for (_, reason) in skipped {
            let key = reason
                .split("(os error ")
                .nth(1)
                .and_then(|rest| rest.split(')').next())
                .map_or_else(
                    || format!("text:{reason}"),
                    |code| format!("os_error {code}"),
                );
            *counts.entry(key).or_default() += 1;
        }
        format!("{counts:?}")
    }

    /// Directories of 100 files with 110-character names: a stage of about 800 KiB.
    pub fn grow_tree(tree: &Path) {
        for directory in 0..40 {
            let path = tree.join(format!("grown{directory}"));
            std::fs::create_dir_all(&path).unwrap();
            for file in 0..100 {
                std::fs::write(path.join(format!("{file:0>110}.dat")), b"x").unwrap();
            }
        }
    }
}

use support::*;

// ---- P2 / P4: a really full staging filesystem ----

#[test]
#[ignore = "privileged: needs a small real filesystem as the staging directory (see verify/A4b3_RUNBOOK.md)"]
fn a_really_full_staging_filesystem_ends_the_scan_as_staging_full_and_keeps_the_index() {
    require_gate();
    let staging_root = PathBuf::from(required(STAGING_DIR));
    let stage_dir = staging_root.join("stage");
    let filler = staging_root.join("filler.bin");
    let _ = std::fs::remove_file(&filler);

    let scratch = Scratch::new("enospc");
    let tree = scratch.0.join("tree");
    for file in 0..20 {
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(format!("small{file}.txt")), b"hello").unwrap();
    }
    let mut index = scratch.open(&stage_dir);
    // The free-space preflight is not what this scenario tests: the disk must become full while
    // the stage is written.
    index.set_staging_policy(StagingPolicy {
        min_free_bytes: 0,
        ..StagingPolicy::default()
    });
    let mut registry = VolumeRegistry::new(SourceProbe(tree.clone()));
    registry.refresh(&mut index).unwrap();
    let (lease, scope) = registry.lease_for_path(&tree).unwrap();
    let options = ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    };
    let scan = |index: &mut Index| -> elora_core::Result<ScanSummary> {
        index.scan(
            &lease,
            &scope,
            &options,
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
    };

    let first = scan(&mut index).unwrap();
    assert_eq!(first.files, 20);
    let before = snapshot(&scratch.database());
    assert_eq!(before.completed_scans, 1);

    // The volume is filled until the OS itself says "disk full"; then about 192 KiB are given back:
    // enough to start, far too little for the stage of the grown tree.
    let free_before = free_space(&staging_root);
    let report = fill_until_full(&filler);
    let free_when_full = free_space(&staging_root);
    result(&format!(
        "enospc fill: written_bytes={} kind={:?} os_error={:?} message={:?} free_before={free_before} free_when_full={free_when_full}",
        report.written, report.kind, report.raw_os_error, report.message
    ));
    assert!(
        free_when_full <= 1024 * 1024,
        "the volume is not full: {free_when_full} bytes free after the filler hit the disk-full error"
    );
    leave_free(&filler, report.written, 192 * 1024);
    let free_leaving = free_space(&staging_root);
    result(&format!("enospc leave: free_bytes={free_leaving}"));
    assert!(
        (64 * 1024..=1024 * 1024).contains(&free_leaving),
        "unexpected free space after leaving 192 KiB: {free_leaving}"
    );
    grow_tree(&tree);

    let failed = scan(&mut index);
    let limit = match &failed {
        Err(Error::StagingFull {
            limit: limit @ StagingLimit::Cap { limit_bytes },
            ..
        }) => {
            // `Cap` is the label for both causes; the configured cap tells them apart: it is far
            // above the size of this volume, so the stage cannot have reached it.
            assert!(
                u128::from(*limit_bytes) > u128::from(report.written) * 8,
                "the cap ({limit_bytes}) is not far above the volume size"
            );
            *limit
        }
        other => panic!("expected StagingFull from a real full disk, got {other:?}"),
    };
    let free_after_failed_scan = free_space(&staging_root);
    result(&format!(
        "enospc outcome=StagingFull limit={limit:?} raw_error_of_scan={failed:?} volume_bytes_filled={} free_after_failed_scan={free_after_failed_scan}",
        report.written
    ));

    // The index is exactly as it was; the scan is recorded as interrupted; no stage is left.
    assert_eq!(snapshot(&scratch.database()), before);
    assert_eq!(
        count(
            &scratch.database(),
            "SELECT COUNT(*) FROM scans WHERE status = 'interrupted' AND interrupt_reason = 'staging_full'"
        ),
        1
    );
    assert_eq!(
        count(
            &scratch.database(),
            "SELECT COUNT(*) FROM scans WHERE status = 'running'"
        ),
        0
    );
    let leftovers: Vec<_> = std::fs::read_dir(&stage_dir)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "stage files left behind: {leftovers:?}"
    );
    assert_database_is_sound(&scratch.database());

    // SQLite's own error on the same full volume: the cause behind `Cap` is the disk, not the cap.
    // (Its extended code is SQLITE_FULL, 13, whatever the OS error was; that one is the std error
    // that ended the filler.)
    let sqlite = sqlite_on_full_volume(&staging_root);
    result(&format!("enospc sqlite_on_full_volume: {sqlite:?}"));
    assert!(
        matches!(
            &sqlite,
            rusqlite::Error::SqliteFailure(failure, _)
                if failure.code == rusqlite::ErrorCode::DiskFull
        ),
        "SQLite did not report a full disk on the full volume: {sqlite:?}"
    );

    // With the disk freed the same scan completes and moves the index forward exactly once.
    std::fs::remove_file(&filler).unwrap();
    let free_after = free_space(&staging_root);
    result(&format!("enospc freed: free_bytes={free_after}"));
    assert!(free_after > free_leaving + report.written / 2);
    let again = scan(&mut index).unwrap();
    assert_eq!(again.files, 20 + 4000);
    let after = snapshot(&scratch.database());
    assert_eq!(after.generation, before.generation + 1);
    assert_eq!(after.completed_scans, 2);
    assert_database_is_sound(&scratch.database());
    result("enospc recovery=scan completed after the disk was freed");
}

/// The tree itself is the volume: for the disk-full scenario only the staging disk matters.
struct SourceProbe(PathBuf);

impl VolumeProbe for SourceProbe {
    fn snapshot(&self) -> elora_core::Result<Vec<VolumeSnapshot>> {
        Ok(vec![
            VolumeSnapshot::new(&self.0)
                .with_strong_id("elora-a4b3-enospc-volume")
                .with_media(MediaClass::Ssd)
                .with_total_bytes(1 << 30),
        ])
    }
}

// ---- P3 / P4: the source device is detached in the middle of a scan ----

const TREE_NAME: &str = "elora-a4b3-tree";

#[test]
#[ignore = "privileged: detaches a real device (loop image, VHD); see verify/A4b3_RUNBOOK.md"]
fn detaching_the_source_device_mid_scan_never_damages_the_previous_index() {
    require_gate();
    let mount = PathBuf::from(required(SOURCE_MOUNT));
    let detach = required(DETACH_CMD);
    let reattach = std::env::var(REATTACH_CMD).ok();
    let mode = std::env::var(MODE).unwrap_or_else(|_| "unspecified".into());
    let trigger: usize = std::env::var(TRIGGER_READ)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    assert!(
        mount_present(&mount),
        "{} is not a mounted volume of its own",
        mount.display()
    );

    // 400 directories of 3 files on the disposable volume; the trigger comes long before the end.
    let tree = mount.join(TREE_NAME);
    let _ = std::fs::remove_dir_all(&tree);
    for directory in 0..400 {
        let path = tree.join(format!("d{directory:03}"));
        std::fs::create_dir_all(&path).unwrap();
        for file in 0..3 {
            std::fs::write(path.join(format!("f{file}.txt")), b"payload").unwrap();
        }
    }
    #[cfg(unix)]
    {
        let _ = Command::new("sync").status();
    }

    let scratch = Scratch::new("detach");
    let staging = scratch.0.join("work").join("staging");
    let mut index = scratch.open(&staging);
    let mut registry = VolumeRegistry::new(MountProbe(mount.clone()));
    registry.refresh(&mut index).unwrap();
    let (lease, scope) = registry.lease_for_path(&tree).unwrap();
    let guard_name = std::env::var("ELORA_A4B3_GUARD").unwrap_or_else(|_| "mount".into());
    let guard: Box<dyn ScanGuard> = match guard_name.as_str() {
        "mount" => Box::new(mount_guard(mount.clone())),
        "unchecked" => Box::new(UncheckedLease),
        other => panic!("ELORA_A4B3_GUARD must be mount or unchecked, not {other}"),
    };
    let guard: &dyn ScanGuard = &*guard;

    let baseline = index
        .scan(
            &lease,
            &scope,
            &ScanOptions::default(),
            &NoProgress,
            &CancelToken::new(),
            guard,
        )
        .unwrap();
    assert_eq!(baseline.files, 1200);
    let before = snapshot(&scratch.database());
    assert_eq!(before.completed_scans, 1);

    // The second scan: one worker, and the device goes away right before read number `trigger`.
    let detaching = Arc::new(DetachingFs {
        inner: RealFs,
        reads: AtomicUsize::new(0),
        trigger,
        command: detach,
        ran: Mutex::new(None),
    });
    index.set_fs(detaching.clone());
    let options = ScanOptions {
        threads: 1,
        probe_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        hang_cap: Duration::from_secs(20),
        ..ScanOptions::default()
    };
    let started = Instant::now();
    let outcome = index.scan(
        &lease,
        &scope,
        &options,
        &NoProgress,
        &CancelToken::new(),
        guard,
    );
    let elapsed = started.elapsed();

    let (detached, detail) =
        detaching.ran.lock().unwrap().clone().expect(
            "the detach command never ran: the scan read fewer directories than the trigger",
        );
    result(&format!(
        "detach mode={mode} guard={guard_name} command_ok={detached} detail={detail}"
    ));
    assert!(
        detached,
        "the detach command failed, so this method is not usable here (nothing was proven): {detail}"
    );
    let reads = detaching.reads.load(Ordering::SeqCst);
    assert!(
        reads > trigger,
        "the scan ended right at the trigger ({reads} reads)"
    );

    // What happened, recorded as observed.
    let database = scratch.database();
    let after = snapshot(&database);
    let (label, completed) = match &outcome {
        Ok(summary) => (
            format!(
                "Completed files={} skipped_dirs={} changes={:?} skipped_reasons(first {})={}",
                summary.files,
                summary.skipped_dirs,
                summary.changes,
                summary.skipped_paths.len(),
                skipped_reason_codes(&summary.skipped_paths)
            ),
            true,
        ),
        Err(error) => (format!("Error({error:?})"), false),
    };
    if let Ok(summary) = &outcome {
        for (path, reason) in summary.skipped_paths.iter().take(3) {
            result(&format!(
                "detach mode={mode} guard={guard_name} skipped_example path={} reason={reason:?}",
                path.display()
            ));
        }
    }
    let online = count(&database, "SELECT online FROM volumes");
    let (status, reason): (String, Option<String>) = Connection::open(&database)
        .unwrap()
        .query_row(
            "SELECT status, interrupt_reason FROM scans ORDER BY id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    result(&format!(
        "detach mode={mode} guard={guard_name} outcome={label} elapsed_ms={} reads={reads} last_scan_status={status} reason={reason:?} volume_online={online} entries={} generation={}",
        elapsed.as_millis(),
        after.entries,
        after.generation
    ));

    // What the OS says about the detached volume right now, raw and as Elora classifies it.
    let detached = !mount_present(&mount);
    result(&format!(
        "detach mode={mode} guard={guard_name} mount_present_after_scan={}",
        !detached
    ));
    result(&format!(
        "detach mode={mode} guard={guard_name} probe metadata(mount)={}",
        describe(&std::fs::metadata(&mount))
    ));
    for relative in ["", "d000", "d399"] {
        let path = if relative.is_empty() {
            tree.clone()
        } else {
            tree.join(relative)
        };
        result(&format!(
            "detach mode={mode} guard={guard_name} probe read_dir({})={}",
            path.display(),
            describe(&std::fs::read_dir(&path))
        ));
    }

    // What must hold whatever the device did.
    assert_eq!(
        count(
            &database,
            "SELECT COUNT(*) FROM changes WHERE kind = 'removed'"
        ),
        0,
        "no false removals"
    );
    assert_eq!(after.entries, before.entries, "no entry lost");
    assert_eq!(after.changes, before.changes, "no change recorded");
    assert_eq!(
        count(
            &database,
            "SELECT COUNT(*) FROM scans WHERE status = 'running'"
        ),
        0,
        "no scan left running"
    );
    if completed {
        // Every unreadable directory kept its rows, so the scan may complete: it is then the same
        // index again, one generation later.
        assert_eq!(after.generation, before.generation + 1);
    } else {
        assert_eq!(after, before, "an ended scan leaves the index as it was");
        assert_eq!(
            status, "interrupted",
            "an ended scan is recorded as interrupted"
        );
    }
    if matches!(outcome, Err(Error::DeviceLost { .. })) {
        assert_eq!(online, 0, "a lost device takes its volume offline");
    }
    assert_database_is_sound(&database);

    // The application tells the registry what it saw.
    if let Err(Error::DeviceLost { .. }) = outcome {
        registry
            .report_device_lost(&index, lease.volume_id)
            .unwrap();
    }

    // While the device is still gone the registry's refresh must notice it: the volume goes
    // offline in the index (a real transition when the scan itself left it online).
    let events_detached = registry.refresh(&mut index).unwrap();
    let online_detached = count(&database, "SELECT online FROM volumes");
    result(&format!(
        "detach mode={mode} guard={guard_name} refresh_while_detached: online_before={online} online_after={online_detached} events={events_detached:?}"
    ));
    if detached {
        assert_eq!(
            online_detached, 0,
            "the volume must be offline after a refresh that does not see it"
        );
        if online == 1 {
            assert!(
                events_detached.iter().any(|event| matches!(
                    event,
                    VolumeEvent::Removed { volume_id, .. } if *volume_id == baseline.volume_id
                )),
                "the refresh took the volume offline without a Removed event: {events_detached:?}"
            );
        }
    }

    // Optional: the device comes back, and the same volume scans again.
    if let Some(command) = reattach {
        let output = run_shell(&command).expect("could not start the reattach command");
        assert!(
            output.status.success(),
            "the reattach command failed: {} {}",
            output.status,
            ascii(&String::from_utf8_lossy(&output.stderr))
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while !mount_present(&mount) {
            assert!(Instant::now() < deadline, "the volume did not come back");
            std::thread::sleep(Duration::from_millis(500));
        }
        index.set_fs(Arc::new(RealFs));
        let events_back = registry.refresh(&mut index).unwrap();
        let online_back = count(&database, "SELECT online FROM volumes");
        result(&format!(
            "detach mode={mode} guard={guard_name} refresh_after_reattach: online_after={online_back} events={events_back:?}"
        ));
        assert_eq!(online_back, 1, "the volume is online again");
        if detached {
            // The transition is real: it was offline in the index and came back through the registry.
            assert_eq!(online_detached, 0);
            assert!(
                events_back.iter().any(|event| matches!(
                    event,
                    VolumeEvent::Arrived { volume_id, is_new: false, .. }
                        if *volume_id == baseline.volume_id
                )),
                "no Arrived event for the known volume: {events_back:?}"
            );
            result(&format!(
                "detach mode={mode} guard={guard_name} transition=offline->online (same volume {})",
                baseline.volume_id.0
            ));
        }
        let (lease, scope) = registry.lease_for_path(&tree).unwrap();
        assert_eq!(lease.volume_id, baseline.volume_id, "the same volume");
        let later = index
            .scan(
                &lease,
                &scope,
                &ScanOptions::default(),
                &NoProgress,
                &CancelToken::new(),
                guard,
            )
            .unwrap();
        assert_eq!(later.files, 1200);
        assert_eq!(
            count(
                &database,
                "SELECT COUNT(*) FROM changes WHERE kind = 'removed'"
            ),
            0
        );
        assert_database_is_sound(&database);
        result(&format!(
            "detach mode={mode} guard={guard_name} reattach=a later scan completed files={}",
            later.files
        ));
    }
}
