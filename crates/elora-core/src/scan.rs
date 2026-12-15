//! Scan of a root into the index, incremental from the second run on.
//!
//! Design:
//! - A pool of worker threads lists directories through [`Fs::read_dir`]
//!   (the real filesystem, or a fake in tests). On Windows the listing already carries size and timestamps, so no extra
//!   `stat` call per file is needed.
//! - Each worker sends one `Listing` per directory over a bounded channel
//!   (backpressure keeps memory flat) and only then queues the subdirectories,
//!   so a parent's listing always reaches staging before its children's.
//! - The caller writes listings to a per-scan staging database, then replays them
//!   through the existing diff writer in their original order.
//! - Filesystem traversal is staged without holding a main-index transaction. Replaying a
//!   completed stage is one main-index transaction, so readers keep seeing the previous index
//!   until commit and a cancelled or failed apply leaves it intact.
//!
//! Incremental rescan:
//! - The walk is always complete, but the writer diffs every directory listing
//!   against the stored children and writes only differences. Unchanged rows are
//!   not touched, so `entries.last_seen_scan` means "the last scan that inserted
//!   or modified this row", not "last scan that saw it".
//! - The first scan of a root is the baseline and records no `changes`.
//! - A new or removed directory is one `changes` row (with the subtree size),
//!   not one row per file inside it.
//! - A directory that cannot be read keeps its stored rows (it is not "removed").
//! - Directory totals are recomputed from the listings and written only when they changed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Statement, TransactionBehavior};

use crate::category::FileCategory;
use crate::device_error::{DeviceErrorClass, classify_io};
use crate::device_watch::{
    DEFAULT_HANG_CAP, DEFAULT_PROBE_TIMEOUT, DEFAULT_READ_TIMEOUT, DEFAULT_SUSPECT_THRESHOLD,
    DeviceWatch, Fault,
};
use crate::error::StagingLimit;
use crate::fs::{FileKind, Fs};
use crate::index::Sampled;
use crate::index::{
    Index, RootInfo, SampleCheck, StageGuard, StageMetadata, StageStore, StagedChild,
    StagedChildKind, StagedDirectory, from_sql_integer, is_stage_full, to_sql_integer, unix_now,
};
use crate::jobs::{JobKind, JobPermit};
use crate::lease_guard::{EpochCheck, LeaseVerdict, ScanGuard};
use crate::progress::{CancelToken, ProgressSink};
use crate::scan_status::InterruptReason;
use crate::scan_workers::{Pool, Reservation, worker_count};
use crate::staging_policy::{check_staging_location, estimate_entries};
use crate::volume::VolumeId;
use crate::volume::VolumeInfo;
use crate::volume::registry::VolumeLease;
use crate::volume::scope::{normalize_scope, scope_to_path, scopes_equal, scopes_overlap};
use crate::{Error, Result};

/// Directory listings buffered between the workers and the SQLite writer.
const CHANNEL_CAPACITY: usize = 256;
/// How often idle workers re-check for cancellation.
/// Bounds of the monitor's wake-up interval while waiting for listings.
const MIN_TICK: Duration = Duration::from_millis(5);
const MAX_TICK: Duration = Duration::from_millis(250);
const IDLE_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// Worker threads for directory reading. `0` = number of CPUs.
    pub threads: usize,
    /// Report progress every this many processed entries (minimum 1).
    pub progress_interval: u64,
    /// Suspect device errors (see `device_error`) that trigger a re-probe of the device.
    pub suspect_threshold: u32,
    /// How long a re-probe may take; a probe that does not answer in time confirms a lost device.
    pub probe_timeout: Duration,
    /// A single directory read that takes this long triggers one immediate re-probe of the device
    /// (not three observations: `suspect_threshold` is for ordinary device errors). If the probe
    /// does not confirm a loss the scan keeps waiting, up to `hang_cap`.
    pub read_timeout: Duration,
    /// A single directory read that takes this long ends the scan: with `Error::DeviceLost` if a final
    /// probe confirms the loss, otherwise with a timeout `Error::Io` (status `failed`). The stuck
    /// worker is abandoned; see `scan_workers` for what that means and its limits.
    pub hang_cap: Duration,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            threads: 0,
            progress_interval: 2048,
            suspect_threshold: DEFAULT_SUSPECT_THRESHOLD,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            read_timeout: DEFAULT_READ_TIMEOUT,
            hang_cap: DEFAULT_HANG_CAP,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanProgress {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Unreadable directories plus entries that could not be read.
    pub skipped: u64,
}

/// Number of recorded `changes` rows by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    pub added: u64,
    pub removed: u64,
    pub modified: u64,
}

/// Maximum number of skipped paths kept in a summary (for diagnostics).
pub const MAX_SKIPPED_PATHS: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanSummary {
    pub scan_id: i64,
    pub root_id: i64,
    pub volume_id: VolumeId,
    /// `true` when this was the first scan of the root (baseline, no changes recorded).
    pub first_scan: bool,
    /// Files in the index after the scan. Unreadable directories keep their stored files.
    pub files: u64,
    /// Directories, including the root itself.
    pub dirs: u64,
    pub total_bytes: u64,
    pub skipped_dirs: u64,
    pub skipped_files: u64,
    /// Up to [`MAX_SKIPPED_PATHS`] directories that could not be read, with the OS error.
    pub skipped_paths: Vec<(PathBuf, String)>,
    pub changes: ChangeCounts,
}

#[derive(Clone, Copy, Debug)]
struct FileMeta {
    size: u64,
    modified: Option<i64>,
}

enum ChildKind {
    File(Option<FileMeta>),
    Dir { token: u64 },
}

struct Child {
    name: OsString,
    kind: ChildKind,
}

/// The contents of one directory, as read by a worker.
struct Listing {
    /// Identifies the directory; the writer maps it to a row.
    token: u64,
    path: PathBuf,
    children: Vec<Child>,
    /// Set when the directory could not be listed: the OS error text.
    read_error: Option<String>,
    entry_errors: u64,
    /// What the errors of this directory said about the device.
    fault: Fault,
}

struct Queue {
    dirs: Vec<(u64, PathBuf)>,
    /// Directories queued or currently being read.
    pending: usize,
}

/// Everything the worker threads use. Owned (behind an `Arc`) by each worker, so that a worker
/// stuck in an OS call can outlive the scan that started it.
struct Shared {
    fs: Arc<dyn Fs>,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Hint for idle workers; the authoritative abort flag is inside `pool`.
    abort: AtomicBool,
    next_token: AtomicU64,
    pool: Pool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Debug)]
enum ChangeKind {
    Added,
    Removed,
    Modified,
}

impl ChangeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Modified => "modified",
        }
    }
}

/// A stored child row, as loaded for the diff.
struct Existing {
    id: i64,
    is_dir: bool,
    size: u64,
    modified: Option<i64>,
    /// Directories: stored recursive totals (bytes, files).
    subtree: Option<(u64, u64)>,
}

/// Running totals of one directory, resolved to subtree totals at the end.
struct DirAccumulator {
    id: i64,
    parent: Option<usize>,
    bytes: u64,
    files: u64,
    /// Stored totals before this scan (None for new directories).
    old_totals: Option<(u64, u64)>,
    /// This directory is new in this scan (or the whole scan is a baseline):
    /// nothing to diff against and no per-child changes to record.
    is_new: bool,
    /// The `changes` row of a new top-most directory; its size is filled in at the end.
    change_id: Option<i64>,
}

/// The single SQLite writer: turns listings into row updates.
struct Writer<'a> {
    select_children: Statement<'a>,
    insert: Statement<'a>,
    update_file: Statement<'a>,
    delete_entry: Statement<'a>,
    insert_change: Statement<'a>,
    connection: &'a rusqlite::Connection,
    dirs: Vec<DirAccumulator>,
    /// Directory token -> index in `dirs`, until that directory's listing arrives.
    awaiting_listing: HashMap<u64, usize>,
    summary: ScanSummary,
    /// Absolute location of the scan root while this scan runs.
    base: PathBuf,
    /// The scope of the root inside the volume ('/'-separated, may be empty).
    scope: String,
    baseline: bool,
    processed: u64,
    interval: u64,
}

impl Writer<'_> {
    /// Ends the writing phase, releasing the prepared statements.
    fn finish(self) -> (Vec<DirAccumulator>, ScanSummary) {
        (self.dirs, self.summary)
    }

    fn load_children(&mut self, dir_id: i64) -> Result<HashMap<String, Existing>> {
        let rows = self.select_children.query_map([dir_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?;
        let mut children = HashMap::new();
        for row in rows {
            let (name, id, is_dir, size, modified, subtree_bytes, subtree_files) = row?;
            let subtree = match (subtree_bytes, subtree_files) {
                (Some(bytes), Some(files)) => {
                    Some((from_sql_integer(bytes)?, from_sql_integer(files)?))
                }
                _ => None,
            };
            children.insert(
                name,
                Existing {
                    id,
                    is_dir,
                    size: from_sql_integer(size)?,
                    modified,
                    subtree,
                },
            );
        }
        Ok(children)
    }

    /// Volume-relative, '/'-separated form of an absolute path under the scan root.
    fn relative_path(&self, path: &Path) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.scope.is_empty() {
            parts.push(self.scope.clone());
        }
        for component in path.strip_prefix(&self.base).unwrap_or(path).components() {
            if let std::path::Component::Normal(name) = component {
                parts.push(name.to_string_lossy().into_owned());
            }
        }
        parts.join("/")
    }

    fn record_change(
        &mut self,
        kind: ChangeKind,
        path: &Path,
        is_dir: bool,
        old_size: Option<u64>,
        new_size: Option<u64>,
    ) -> Result<i64> {
        let to_sql = |value: Option<u64>| value.map(to_sql_integer).transpose();
        self.insert_change.execute(rusqlite::params![
            self.summary.scan_id,
            kind.as_str(),
            self.relative_path(path),
            is_dir,
            to_sql(old_size)?,
            to_sql(new_size)?
        ])?;
        match kind {
            ChangeKind::Added => self.summary.changes.added += 1,
            ChangeKind::Removed => self.summary.changes.removed += 1,
            ChangeKind::Modified => self.summary.changes.modified += 1,
        }
        Ok(self.connection.last_insert_rowid())
    }

    /// Deletes a stored row (a directory takes its descendants with it) and records it.
    fn remove_existing(&mut self, path: &Path, old: &Existing) -> Result<()> {
        let old_size = if old.is_dir {
            old.subtree.map(|(bytes, _)| bytes)
        } else {
            Some(old.size)
        };
        self.record_change(ChangeKind::Removed, path, old.is_dir, old_size, None)?;
        self.delete_entry.execute([old.id])?;
        Ok(())
    }

    fn add_file_totals(&mut self, dir_index: usize, size: u64) {
        let dir = &mut self.dirs[dir_index];
        dir.bytes = dir.bytes.saturating_add(size);
        dir.files += 1;
        self.summary.files += 1;
        self.summary.total_bytes = self.summary.total_bytes.saturating_add(size);
    }

    fn apply_staged(
        &mut self,
        listing: Listing,
        progress: &dyn ProgressSink<ScanProgress>,
        cancel: &CancelToken,
    ) -> Result<()> {
        cancel.check()?;
        let Some(dir_index) = self.awaiting_listing.remove(&listing.token) else {
            // The directory itself was not stored (name collision): skip its subtree.
            self.summary.skipped_dirs += 1;
            return Ok(());
        };
        self.summary.skipped_files += listing.entry_errors;

        if let Some(reason) = listing.read_error {
            // Keep the stored subtree as it is: unreadable is not removed.
            self.summary.skipped_dirs += 1;
            if self.summary.skipped_paths.len() < MAX_SKIPPED_PATHS {
                self.summary.skipped_paths.push((listing.path, reason));
            }
            if let Some((bytes, files)) = self.dirs[dir_index].old_totals {
                let dir = &mut self.dirs[dir_index];
                dir.bytes = bytes;
                dir.files = files;
                self.summary.files += files;
                self.summary.total_bytes = self.summary.total_bytes.saturating_add(bytes);
            }
            return Ok(());
        }

        let dir_id = self.dirs[dir_index].id;
        let dir_is_new = self.dirs[dir_index].is_new;
        let record = !self.baseline && !dir_is_new;
        let mut existing = if dir_is_new {
            HashMap::new()
        } else {
            self.load_children(dir_id)?
        };
        let (root_id, scan_id) = (self.summary.root_id, self.summary.scan_id);

        for child in listing.children {
            let name = child.name.to_string_lossy().into_owned();
            let path = listing.path.join(&child.name);
            let found = existing.remove(&name);

            match child.kind {
                ChildKind::Dir { token } => {
                    if let Some(old) = found.as_ref().filter(|old| old.is_dir) {
                        // Known directory: keep its row; totals are compared at the end.
                        self.dirs.push(DirAccumulator {
                            id: old.id,
                            parent: Some(dir_index),
                            bytes: 0,
                            files: 0,
                            old_totals: old.subtree,
                            is_new: false,
                            change_id: None,
                        });
                        self.awaiting_listing.insert(token, self.dirs.len() - 1);
                        self.summary.dirs += 1;
                    } else {
                        if let Some(old) = &found {
                            self.remove_existing(&path, old)?; // a file became a directory
                        }
                        let inserted = self.insert.execute(rusqlite::params![
                            root_id,
                            dir_id,
                            name,
                            true,
                            0_i64,
                            Option::<i64>::None,
                            Option::<String>::None,
                            Option::<&str>::None,
                            scan_id
                        ])?;
                        if inserted == 0 {
                            continue; // counted when its listing arrives without a token
                        }
                        let id = self.connection.last_insert_rowid();
                        let change_id = if record {
                            Some(self.record_change(ChangeKind::Added, &path, true, None, None)?)
                        } else {
                            None
                        };
                        self.dirs.push(DirAccumulator {
                            id,
                            parent: Some(dir_index),
                            bytes: 0,
                            files: 0,
                            old_totals: None,
                            is_new: true,
                            change_id,
                        });
                        self.awaiting_listing.insert(token, self.dirs.len() - 1);
                        self.summary.dirs += 1;
                    }
                }
                ChildKind::File(None) => {
                    self.summary.skipped_files += 1;
                    match found {
                        // Could not be read now: keep the stored row and its size.
                        Some(old) if !old.is_dir => self.add_file_totals(dir_index, old.size),
                        Some(old) => self.remove_existing(&path, &old)?,
                        None => {}
                    }
                    continue;
                }
                ChildKind::File(Some(meta)) => {
                    match found {
                        Some(old) if !old.is_dir => {
                            if old.size != meta.size || old.modified != meta.modified {
                                self.update_file.execute(rusqlite::params![
                                    to_sql_integer(meta.size)?,
                                    meta.modified,
                                    scan_id,
                                    old.id
                                ])?;
                                if record {
                                    self.record_change(
                                        ChangeKind::Modified,
                                        &path,
                                        false,
                                        Some(old.size),
                                        Some(meta.size),
                                    )?;
                                }
                            }
                        }
                        other => {
                            if let Some(old) = &other {
                                self.remove_existing(&path, old)?; // a directory became a file
                            }
                            let extension = Path::new(&name)
                                .extension()
                                .and_then(|extension| extension.to_str())
                                .map(str::to_lowercase)
                                .filter(|extension| !extension.is_empty());
                            let category = FileCategory::from_extension(
                                extension.as_deref().unwrap_or_default(),
                            )
                            .storage_key();
                            let inserted = self.insert.execute(rusqlite::params![
                                root_id,
                                dir_id,
                                name,
                                false,
                                to_sql_integer(meta.size)?,
                                meta.modified,
                                extension,
                                category,
                                scan_id
                            ])?;
                            if inserted == 0 {
                                self.summary.skipped_files += 1;
                                continue;
                            }
                            if record {
                                self.record_change(
                                    ChangeKind::Added,
                                    &path,
                                    false,
                                    None,
                                    Some(meta.size),
                                )?;
                            }
                        }
                    }
                    self.add_file_totals(dir_index, meta.size);
                }
            }

            self.processed += 1;
            if self.processed.is_multiple_of(self.interval) {
                cancel.check()?;
                progress.report(snapshot(&self.summary));
            }
        }

        // Stored children that are no longer listed were removed.
        for (name, old) in existing {
            self.remove_existing(&listing.path.join(name), &old)?;
        }
        Ok(())
    }
}

impl Index {
    /// Scans `scope` of the leased volume and brings its rows up to date.
    ///
    /// `scope` is relative to the volume root (empty = the whole volume) and must
    /// not overlap another scope of the same volume. The first scan of a scope is
    /// the baseline; later scans update rows in place and record `changes`.
    ///
    /// Before diffing against stored rows, a sample of the stored files is checked
    /// against the mounted volume; if it does not match, `Error::IdentityMismatch`
    /// is returned and nothing is changed (see `VolumeRegistry::resolve_mismatch`).
    ///
    /// If the device is lost (see `device_watch`), `Error::DeviceLost` is returned: before a scan
    /// row exists (root check, sample check) nothing is written; during the scan the scan is
    /// marked `interrupted` and the volume offline in the index. The caller must then call
    /// `VolumeRegistry::report_device_lost`; `scan` itself never touches the registry.
    ///
    /// A directory read that does not return is handled by `ScanOptions::read_timeout` (one
    /// immediate re-probe) and `ScanOptions::hang_cap` (the scan ends: `DeviceLost` if a final probe
    /// confirms the loss, otherwise a timeout `Error::Io`). The stuck worker is abandoned, not
    /// terminated; the limits of that are described in `scan_workers`. Cancellation also returns
    /// promptly without waiting for a blocked read. A scan that could exceed the cap of abandoned
    /// workers is refused before anything is written.
    ///
    /// `guard` validates the lease once, before the stage is completed (see `lease_guard`): the
    /// caller's check, with a fresh probe of the volume, is a required argument and cannot be left
    /// out; `UncheckedLease` is the explicit bypass for tests and demos. `Stale` gives
    /// `Error::LeaseStale` and a changed device gives `Error::IdentityChanged`; in both cases the
    /// nothing has been written to the index (the guard runs before the stage is completed and
    /// never inside a write transaction), and the scan row is marked `interrupted` (`lease_stale` or
    /// `identity_changed`) in a transaction of its own. The volume is not touched: after
    /// `LeaseStale` the caller has nothing more to record, after `IdentityChanged` it uses
    /// `VolumeRegistry::resolve_mismatch`. The lease can still change between the guard's answer and
    /// the commit; closing that gap atomically is up to the A3 writer.
    ///
    /// Call this on the thread that owns the index; it blocks until done. On
    /// cancellation, failure or interruption the previous index (and its change history) is unchanged.
    pub fn scan(
        &mut self,
        lease: &VolumeLease,
        scope: &Path,
        options: &ScanOptions,
        progress: &dyn ProgressSink<ScanProgress>,
        cancel: &CancelToken,
        guard: &dyn ScanGuard,
    ) -> Result<ScanSummary> {
        cancel.check()?;
        // One job per volume. A refused scan returns here, before it reads, writes or touches the
        // filesystem. The permit is released when `scan_locked` returns or unwinds.
        let permit = self.jobs().try_acquire(lease.volume_id, JobKind::Scan)?;
        self.scan_locked(
            permit,
            ScanRequest {
                lease,
                scope,
                options,
                progress,
                cancel,
                guard,
            },
        )
    }

    /// The body of [`scan`](Self::scan), run while holding the volume's permit.
    pub(crate) fn scan_locked(
        &mut self,
        _permit: JobPermit,
        request: ScanRequest<'_>,
    ) -> Result<ScanSummary> {
        let ScanRequest {
            lease,
            scope,
            options,
            progress,
            cancel,
            guard,
        } = request;
        let requested = normalize_scope(scope)?;
        let volume = self
            .volume(lease.volume_id)?
            .ok_or(Error::VolumeNotFound(lease.volume_id.0))?;
        let existing = self.find_scope(lease.volume_id, &requested)?;
        // Keep the stored spelling of a scope that already exists (case may differ on Windows).
        let scope_key = existing
            .as_ref()
            .map_or(requested, |root| root.scope.clone());

        // Every worker of this scan, and one probe thread, might have to be abandoned: reserve that
        // capacity now, before anything is written. Unused slots go back when the scan ends.
        let threads = worker_count(options.threads);
        let ledger = self.abandon_ledger(lease.volume_id);
        let reservation = ledger.reserve(threads + 1).ok_or_else(|| {
            Error::from(io::Error::other(format!(
                "scan not started: {} scan threads from earlier scans of this volume are still blocked in OS calls (limit {})",
                ledger.live(),
                ledger.cap(),
            )))
        })?;

        let root = lease.absolute(&scope_to_path(&scope_key));
        let metadata = self.fs().symlink_metadata(&root).map_err(|error| {
            if classify_io(&error) == DeviceErrorClass::DeviceLost {
                Error::DeviceLost {
                    volume_id: lease.volume_id.0,
                }
            } else {
                Error::io(&root, error)
            }
        })?;
        if metadata.kind != FileKind::Dir {
            return Err(Error::io(
                &root,
                io::Error::new(io::ErrorKind::InvalidInput, "scan root must be a directory"),
            ));
        }

        // Is this the volume that was indexed? Stats a few files; takes no write lock.
        // A lost device is reported as such, not as a different device.
        let mut watch = DeviceWatch::new(
            Arc::clone(self.fs()),
            lease.mount_point.clone(),
            options.suspect_threshold,
            options.probe_timeout,
            cancel.clone(),
            Some(reservation.clone()),
        );
        match self.verify_volume_sample_watched(lease.volume_id, &lease.mount_point, &mut watch)? {
            Sampled::DeviceLost => {
                return Err(Error::DeviceLost {
                    volume_id: lease.volume_id.0,
                });
            }
            Sampled::Check(SampleCheck::Mismatch { checked, matched }) => {
                return Err(Error::IdentityMismatch {
                    volume_id: lease.volume_id.0,
                    checked,
                    matched,
                });
            }
            Sampled::Check(_) => {}
        }

        // The staging rules (location, free space): a refusal here has written nothing.
        self.preflight_staging(lease, &volume, &root, &scope_key)?;

        let (root_id, scan_id, generation) = self.begin_scan(lease.volume_id, &scope_key)?;
        let result = self.run_scan(
            lease,
            guard,
            &root,
            &scope_key,
            lease.volume_id,
            root_id,
            scan_id,
            generation,
            options,
            threads,
            reservation,
            progress,
            cancel,
        );
        match result {
            Ok(summary) => Ok(summary),
            Err(error) => {
                // An interrupted scan is recorded in a transaction of its own: the scan transaction
                // has been rolled back by now, so the previous index is untouched. A lost device
                // also takes the volume offline in the index; a stale lease or a changed device
                // leaves the volume to the registry. Best effort throughout: the original error is
                // what the caller needs.
                let interrupted = match &error {
                    Error::DeviceLost { .. } => self
                        .interrupt_scan_device_lost(scan_id, lease.volume_id)
                        .unwrap_or(false),
                    Error::LeaseStale { .. } => self
                        .interrupt_scan(scan_id, lease.volume_id, InterruptReason::LeaseStale)
                        .unwrap_or(false),
                    Error::IdentityChanged { .. } => self
                        .interrupt_scan(scan_id, lease.volume_id, InterruptReason::IdentityChanged)
                        .unwrap_or(false),
                    Error::IndexChanged { .. } => self
                        .interrupt_scan(scan_id, lease.volume_id, InterruptReason::IndexChanged)
                        .unwrap_or(false),
                    Error::StagingFull { .. } => self
                        .interrupt_scan(scan_id, lease.volume_id, InterruptReason::StagingFull)
                        .unwrap_or(false),
                    _ => false,
                };
                if !interrupted {
                    let status = if matches!(error, Error::Cancelled) {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    let _ = self.writer().call(move |connection| {
                        connection.execute(
                            "UPDATE scans SET status = ?1, finished_at = ?2 WHERE id = ?3",
                            rusqlite::params![status, unix_now(), scan_id],
                        )?;
                        Ok(())
                    });
                }
                Err(error)
            }
        }
    }

    /// The existing root with this scope, or an error if the scope overlaps another one.
    fn find_scope(&self, volume_id: VolumeId, scope: &str) -> Result<Option<RootInfo>> {
        for root in self.roots_of_volume(volume_id)? {
            if scopes_equal(&root.scope, scope) {
                return Ok(Some(root));
            }
            if scopes_overlap(&root.scope, scope) {
                return Err(Error::OverlappingScope {
                    existing: root.scope,
                    requested: scope.to_string(),
                });
            }
        }
        Ok(None)
    }

    /// Checks that this scan's stage may be written where staging is configured: not inside the
    /// scanned directory, not on a scanned volume that may vanish, and with enough free space
    /// (see `staging_policy`). Touches nothing. If the free space of the staging disk cannot be
    /// told, the scan goes ahead and the cap still limits its stage.
    fn preflight_staging(
        &self,
        lease: &VolumeLease,
        volume: &VolumeInfo,
        root: &Path,
        scope_key: &str,
    ) -> Result<()> {
        let volume_id = lease.volume_id;
        check_staging_location(
            volume_id.0,
            self.staging_dir(),
            &lease.mount_point,
            root,
            volume.media,
            &|path| path.canonicalize(),
        )?;
        let Some(available) = self.free_space().available(self.staging_dir()) else {
            return Ok(());
        };
        let previous_files: Option<u64> = self
            .connection()
            .query_row(
                "SELECT s.file_count FROM scans s JOIN roots r ON r.id = s.root_id
                 WHERE r.volume_id = ?1 AND r.relative_path = ?2 AND s.status = 'completed'
                 ORDER BY s.id DESC LIMIT 1",
                rusqlite::params![volume_id.0, scope_key],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .and_then(|files| u64::try_from(files).ok());
        let used_bytes = self
            .volume_samples(volume_id, 1)?
            .last()
            .map(|sample| sample.total_bytes.saturating_sub(sample.available_bytes));
        let needed = self
            .staging_policy()
            .required_free_bytes(estimate_entries(previous_files, used_bytes));
        if available < needed {
            return Err(Error::StagingFull {
                volume_id: volume_id.0,
                limit: StagingLimit::FreeSpace {
                    needed_bytes: needed,
                    available_bytes: available,
                },
            });
        }
        Ok(())
    }

    /// Creates the scan row (and the root, if new). Also returns the volume's `index_generation` as
    /// of this transaction: the apply refuses to run if it has moved by then.
    fn begin_scan(&self, volume_id: VolumeId, scope: &str) -> Result<(i64, i64, i64)> {
        let scope = scope.to_string();
        self.writer().call(move |connection| {
            let transaction = connection.transaction()?;
            // A scan of this volume that is still marked running cannot be alive: the volume's
            // job permit is held by this very scan. Its process died mid-scan. Other volumes'
            // scans are none of this scan's business.
            transaction.execute(
                "UPDATE scans SET status = 'failed', finished_at = ?1
                 WHERE status = 'running'
                   AND root_id IN (SELECT id FROM roots WHERE volume_id = ?2)",
                rusqlite::params![unix_now(), volume_id.0],
            )?;
            transaction.execute(
                "INSERT OR IGNORE INTO roots (volume_id, relative_path, added_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![volume_id.0, scope, unix_now()],
            )?;
            let root_id: i64 = transaction.query_row(
                "SELECT id FROM roots WHERE volume_id = ?1 AND relative_path = ?2",
                rusqlite::params![volume_id.0, scope],
                |row| row.get(0),
            )?;
            transaction.execute(
                "INSERT INTO scans (root_id, started_at) VALUES (?1, ?2)",
                rusqlite::params![root_id, unix_now()],
            )?;
            let scan_id = transaction.last_insert_rowid();
            let generation: i64 = transaction
                .query_row(
                    "SELECT index_generation FROM volumes WHERE id = ?1",
                    [volume_id.0],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::VolumeNotFound(volume_id.0))?;
            transaction.commit()?;
            Ok((root_id, scan_id, generation))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_scan(
        &mut self,
        lease: &VolumeLease,
        guard: &dyn ScanGuard,
        root: &Path,
        scope: &str,
        volume_id: VolumeId,
        root_id: i64,
        scan_id: i64,
        generation: i64,
        options: &ScanOptions,
        threads: usize,
        reservation: Reservation,
        progress: &dyn ProgressSink<ScanProgress>,
        cancel: &CancelToken,
    ) -> Result<ScanSummary> {
        let fs = Arc::clone(self.fs());
        let ledger = self.abandon_ledger(volume_id);
        let staging_dir = self.staging_dir().to_path_buf();

        // Device monitoring stays active while the filesystem is scanned. The main database
        // transaction is deliberately deferred until the completed stage is ready to replay.
        let mut watch = DeviceWatch::new(
            Arc::clone(&fs),
            root.to_path_buf(),
            options.suspect_threshold,
            options.probe_timeout,
            cancel.clone(),
            Some(reservation.clone()),
        );

        let shared = Arc::new(Shared {
            fs,
            queue: Mutex::new(Queue {
                dirs: vec![(0, root.to_path_buf())],
                pending: 1,
            }),
            wake: Condvar::new(),
            abort: AtomicBool::new(false),
            next_token: AtomicU64::new(1),
            pool: Pool::new(threads, ledger),
        });
        let (sender, receiver) = mpsc::sync_channel::<Listing>(CHANNEL_CAPACITY);
        // The guard removes the stage files on every way out that is not a successful commit.
        let mut stage = StageGuard::new(StageStore::create(
            &staging_dir,
            StageMetadata {
                scan_id,
                root_id,
                volume_id: volume_id.0,
            },
        )?);
        let cap_bytes = self.staging_policy().cap_bytes;
        stage.limit_size(cap_bytes)?;

        let mut outcome: Result<()> = Ok(());
        let mut handles = Vec::with_capacity(threads);
        for index in 0..threads {
            let (shared, sender, cancel) = (Arc::clone(&shared), sender.clone(), cancel.clone());
            let spawned = std::thread::Builder::new()
                .name(format!("elora-scan-{index}"))
                .spawn(move || worker(shared, index, sender, cancel));
            match spawned {
                Ok(handle) => handles.push(Some(handle)),
                Err(error) => {
                    // The slots of workers that never started stay idle; cleanup below handles them.
                    handles.push(None);
                    outcome = Err(Error::from(error));
                    break;
                }
            }
        }
        drop(sender);

        if outcome.is_ok() {
            let tick = options
                .read_timeout
                .min(options.hang_cap)
                .div_f32(4.0)
                .clamp(MIN_TICK, MAX_TICK);
            let mut last_poll = Instant::now();
            loop {
                match receiver.recv_timeout(tick) {
                    Ok(listing) => {
                        if let Err(error) = cancel.check() {
                            outcome = Err(error);
                            break;
                        }
                        match watch.observe_fault(listing.fault) {
                            Ok(false) => {}
                            Ok(true) => {
                                outcome = Err(Error::DeviceLost {
                                    volume_id: volume_id.0,
                                });
                                break;
                            }
                            Err(error) => {
                                outcome = Err(error);
                                break;
                            }
                        }
                        let staged = match staged_directory(root, listing) {
                            Ok(staged) => staged,
                            Err(error) => {
                                outcome = Err(error);
                                break;
                            }
                        };
                        if let Err(error) = stage.append_directory(&staged) {
                            outcome = Err(staging_error(volume_id, cap_bytes, error));
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    // Every worker is done.
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                // Cancellation must not wait for a worker that is stuck in an OS call.
                if let Err(error) = cancel.check() {
                    outcome = Err(error);
                    break;
                }
                if last_poll.elapsed() >= tick {
                    last_poll = Instant::now();
                    if let Err(error) =
                        check_for_hung_reads(&shared, &mut watch, options, volume_id)
                    {
                        outcome = Err(error);
                        break;
                    }
                }
            }
        }

        // Terminal cleanup. Order matters: (1) set the abort flag and decide, in one synchronized
        // step, which workers are inside a read; (2) drop the receiver, which unblocks workers that
        // are waiting to send; (3) join the workers that cannot be inside a read and detach the rest.
        let joinable = shared.pool.begin_cleanup(&reservation);
        shared.abort.store(true, Ordering::Relaxed);
        drop(receiver);
        shared.wake.notify_all();
        let mut worker_panic = None;
        for (handle, joinable) in handles.into_iter().zip(joinable) {
            // A worker that is not joinable was abandoned: its thread ends on its own when the OS
            // call returns.
            if let Some(handle) = handle
                && joinable
                && let Err(payload) = handle.join()
            {
                worker_panic.get_or_insert(payload);
            }
        }
        if let Some(payload) = worker_panic {
            std::panic::resume_unwind(payload);
        }
        outcome?;
        cancel.check()?;

        // The caller's last word on the lease, given before the stage is completed and outside any
        // write transaction: a device probe never holds the write lock. Nothing has touched the
        // index yet, so a refusal leaves it exactly as it was; `scan` records the interruption.
        // A cancellation that arrived while the guard was running wins over any verdict.
        let verdict = guard.check(lease);
        cancel.check()?;
        match verdict {
            LeaseVerdict::Current => {}
            LeaseVerdict::Stale => {
                return Err(Error::LeaseStale {
                    volume_id: volume_id.0,
                });
            }
            LeaseVerdict::IdentityChanged => {
                return Err(Error::IdentityChanged {
                    volume_id: volume_id.0,
                });
            }
        }

        stage
            .complete()
            .map_err(|error| staging_error(volume_id, cap_bytes, error))?;
        let plan = ApplyPlan {
            stage_path: stage.path().to_path_buf(),
            root: root.to_path_buf(),
            scope: scope.to_string(),
            volume_id,
            root_id,
            scan_id,
            lease: lease.clone(),
            expected_generation: generation,
            epoch: guard.epoch_check(),
        };
        match self.apply_stage(plan, options, progress, cancel) {
            Ok(summary) => {
                // Removed only now that the transaction is committed.
                stage.finish();
                progress.report(snapshot(&summary));
                Ok(summary)
            }
            Err(error) => {
                if completed_stage_is_recoverable(&error) {
                    stage.retain();
                }
                Err(error)
            }
        }
    }

    /// Replays a completed stage into the index on the writer thread, in one `BEGIN IMMEDIATE`
    /// transaction, and commits it. Any error returns before the commit, which rolls the
    /// transaction back. Progress events are delivered to `progress` on the calling thread.
    fn apply_stage(
        &self,
        plan: ApplyPlan,
        options: &ScanOptions,
        progress: &dyn ProgressSink<ScanProgress>,
        cancel: &CancelToken,
    ) -> Result<ScanSummary> {
        let interval = options.progress_interval;
        let cancel = cancel.clone();
        self.writer().call_with_events(
            move |connection, emit| {
                apply_stage_in(connection, &plan, interval, &EmitSink(emit), &cancel)
            },
            |event| progress.report(event),
        )
    }
}

/// The apply transaction itself. Runs on the writer thread, which owns `connection`.
fn apply_stage_in(
    connection: &mut Connection,
    plan: &ApplyPlan,
    progress_interval: u64,
    progress: &dyn ProgressSink<ScanProgress>,
    cancel: &CancelToken,
) -> Result<ScanSummary> {
    let (volume_id, root_id, scan_id) = (plan.volume_id, plan.root_id, plan.scan_id);
    let (stage_path, root, scope) = (&plan.stage_path, &plan.root, &plan.scope);
    let mut reader = StageStore::open_completed(stage_path)?;
    let expected = StageMetadata {
        scan_id,
        root_id,
        volume_id: volume_id.0,
    };
    if reader.metadata() != expected {
        return Err(Error::System(
            "staging metadata does not match the active scan".into(),
        ));
    }
    // Only now, after all filesystem I/O and staging writes have finished, open the
    // main-index transaction. Readers and other volumes remain unblocked during scanning.
    // The lease is checked (from memory) before the transaction begins, so that a scan whose
    // device is already gone never takes the write lock.
    cancel.check()?;
    plan.check_epoch()?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Holding the write lock, nobody can change the generation any more: this comparison is final.
    let generation: i64 = transaction
        .query_row(
            "SELECT index_generation FROM volumes WHERE id = ?1",
            [volume_id.0],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::VolumeNotFound(volume_id.0))?;
    if generation != plan.expected_generation {
        return Err(Error::IndexChanged {
            volume_id: volume_id.0,
        });
    }
    let existing_root: Option<(i64, Option<i64>, Option<i64>)> = transaction
        .query_row(
            "SELECT id, subtree_bytes, subtree_files FROM entries
             WHERE root_id = ?1 AND parent_id IS NULL",
            [root_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let baseline = existing_root.is_none();
    let (root_row, root_old_totals) = match existing_root {
        Some((id, Some(bytes), Some(files))) => (
            id,
            Some((from_sql_integer(bytes)?, from_sql_integer(files)?)),
        ),
        Some((id, _, _)) => (id, None),
        None => {
            transaction.execute(
                "INSERT INTO entries (root_id, parent_id, name, is_dir, last_seen_scan)
                 VALUES (?1, NULL, ?2, 1, ?3)",
                rusqlite::params![root_id, scope, scan_id],
            )?;
            (transaction.last_insert_rowid(), None)
        }
    };
    let mut writer = Writer {
        select_children: transaction.prepare(
            "SELECT name, id, is_dir, size, modified, subtree_bytes, subtree_files
             FROM entries WHERE parent_id = ?1",
        )?,
        insert: transaction.prepare(
            "INSERT OR IGNORE INTO entries
                (root_id, parent_id, name, is_dir, size, modified, extension, category, last_seen_scan)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?,
        update_file: transaction.prepare(
            "UPDATE entries SET size = ?1, modified = ?2, last_seen_scan = ?3 WHERE id = ?4",
        )?,
        delete_entry: transaction.prepare("DELETE FROM entries WHERE id = ?1")?,
        insert_change: transaction.prepare(
            "INSERT INTO changes (scan_id, kind, path, is_dir, old_size, new_size)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?,
        connection: &transaction,
        dirs: vec![DirAccumulator {
            id: root_row,
            parent: None,
            bytes: 0,
            files: 0,
            old_totals: root_old_totals,
            is_new: baseline,
            change_id: None,
        }],
        awaiting_listing: HashMap::from([(0, 0)]),
        summary: ScanSummary {
            scan_id,
            root_id,
            volume_id,
            first_scan: baseline,
            files: 0,
            dirs: 1,
            total_bytes: 0,
            skipped_dirs: 0,
            skipped_files: 0,
            skipped_paths: Vec::new(),
            changes: ChangeCounts::default(),
        },
        base: root.to_path_buf(),
        scope: scope.to_string(),
        baseline,
        processed: 0,
        interval: progress_interval.max(1),
    };
    while let Some(directory) = reader.next_directory()? {
        cancel.check()?;
        let listing = listing_from_stage(root, directory);
        writer.apply_staged(listing, progress, cancel)?;
    }
    drop(reader);

    let (mut dirs, summary) = writer.finish();

    // Parents precede children in `dirs`, so one reverse pass rolls totals up.
    for index in (0..dirs.len()).rev() {
        if let Some(parent) = dirs[index].parent {
            let (bytes, files) = (dirs[index].bytes, dirs[index].files);
            dirs[parent].bytes = dirs[parent].bytes.saturating_add(bytes);
            dirs[parent].files += files;
        }
    }
    {
        let mut update = transaction
            .prepare("UPDATE entries SET subtree_bytes = ?1, subtree_files = ?2 WHERE id = ?3")?;
        let mut update_change =
            transaction.prepare("UPDATE changes SET new_size = ?1 WHERE id = ?2")?;
        for (index, dir) in dirs.iter().enumerate() {
            if index % 1024 == 0 {
                cancel.check()?;
            }
            if dir.old_totals != Some((dir.bytes, dir.files)) {
                update.execute(rusqlite::params![
                    to_sql_integer(dir.bytes)?,
                    to_sql_integer(dir.files)?,
                    dir.id
                ])?;
            }
            if let Some(change_id) = dir.change_id {
                update_change.execute(rusqlite::params![to_sql_integer(dir.bytes)?, change_id])?;
            }
        }
    }

    transaction.execute(
        "UPDATE scans SET status = 'completed', finished_at = ?1,
             file_count = ?2, total_bytes = ?3, skipped_dirs = ?4 WHERE id = ?5",
        rusqlite::params![
            unix_now(),
            to_sql_integer(summary.files)?,
            to_sql_integer(summary.total_bytes)?,
            to_sql_integer(summary.skipped_dirs)?,
            scan_id
        ],
    )?;
    transaction.execute(
        "UPDATE volumes SET index_generation = index_generation + 1, last_scan_id = ?1,
             last_scanned_at = ?2 WHERE id = ?3",
        rusqlite::params![scan_id, unix_now(), volume_id.0],
    )?;
    // The last word before the commit: a cancellation or a lease that went stale while the stage
    // was being replayed rolls everything back.
    cancel.check()?;
    plan.check_epoch()?;
    transaction.commit()?;
    Ok(summary)
}

/// Everything `Index::scan` was asked to do, so the permit-holding body takes few arguments.
pub(crate) struct ScanRequest<'a> {
    pub(crate) lease: &'a VolumeLease,
    pub(crate) scope: &'a Path,
    pub(crate) options: &'a ScanOptions,
    pub(crate) progress: &'a dyn ProgressSink<ScanProgress>,
    pub(crate) cancel: &'a CancelToken,
    pub(crate) guard: &'a dyn ScanGuard,
}

/// What `apply_stage` needs to know about the scan whose stage it replays.
struct ApplyPlan {
    stage_path: PathBuf,
    root: PathBuf,
    scope: String,
    volume_id: VolumeId,
    root_id: i64,
    scan_id: i64,
    /// The lease the scan runs under, for the writer's epoch check.
    lease: VolumeLease,
    /// `volumes.index_generation` as of `begin_scan`; the apply refuses to run on another one.
    expected_generation: i64,
    /// The guard's in-memory epoch check, if it supplied one.
    epoch: Option<Arc<dyn EpochCheck>>,
}

impl ApplyPlan {
    /// `Error::LeaseStale` unless the lease is still the current one (or no check was supplied).
    /// Memory only; see [`EpochCheck`].
    fn check_epoch(&self) -> Result<()> {
        match &self.epoch {
            Some(epoch) if !epoch.is_current(&self.lease) => Err(Error::LeaseStale {
                volume_id: self.volume_id.0,
            }),
            _ => Ok(()),
        }
    }
}

/// Forwards the progress of an apply running on the writer thread to the caller's thread.
struct EmitSink<'a>(&'a (dyn Fn(ScanProgress) + Sync));

impl ProgressSink<ScanProgress> for EmitSink<'_> {
    fn report(&self, event: ScanProgress) {
        (self.0)(event);
    }
}

/// A stage write that failed because the stage cannot grow (its cap, or a full disk) becomes
/// `StagingFull`; anything else stays as it is.
fn staging_error(volume_id: VolumeId, cap_bytes: u64, error: Error) -> Error {
    if is_stage_full(&error) {
        Error::StagingFull {
            volume_id: volume_id.0,
            limit: StagingLimit::Cap {
                limit_bytes: cap_bytes,
            },
        }
    } else {
        error
    }
}

/// Whether a completed stage whose apply failed is kept for the startup sweep instead of being
/// removed at once. Cancellation and device loss end the scan for good, so their stage is
/// worthless; a database, I/O or internal failure says nothing against the stage itself.
fn completed_stage_is_recoverable(error: &Error) -> bool {
    !matches!(
        error,
        Error::Cancelled
            | Error::DeviceLost { .. }
            | Error::LeaseStale { .. }
            | Error::IdentityChanged { .. }
            | Error::IndexChanged { .. }
            | Error::StagingFull { .. }
    )
}

fn staged_directory(root: &Path, listing: Listing) -> Result<StagedDirectory> {
    let relative = listing.path.strip_prefix(root).map_err(|_| {
        Error::System("scanner produced a directory outside the requested scan root".into())
    })?;
    let relative_path = relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    let children = listing
        .children
        .into_iter()
        .map(|child| {
            let kind = match child.kind {
                ChildKind::File(meta) => StagedChildKind::File {
                    size: meta.map(|meta| meta.size),
                    modified: meta.and_then(|meta| meta.modified),
                },
                ChildKind::Dir { token } => StagedChildKind::Directory { token },
            };
            StagedChild {
                name: child.name.to_string_lossy().into_owned(),
                kind,
            }
        })
        .collect();
    Ok(StagedDirectory {
        token: listing.token,
        relative_path,
        read_error: listing.read_error,
        entry_errors: listing.entry_errors,
        fault_lost: listing.fault.lost,
        fault_suspects: listing.fault.suspects,
        children,
    })
}

fn listing_from_stage(root: &Path, directory: StagedDirectory) -> Listing {
    let children = directory
        .children
        .into_iter()
        .map(|child| {
            let kind = match child.kind {
                StagedChildKind::File { size, modified } => match size {
                    Some(size) => ChildKind::File(Some(FileMeta { size, modified })),
                    None => ChildKind::File(None),
                },
                StagedChildKind::Directory { token } => ChildKind::Dir { token },
            };
            Child {
                name: OsString::from(child.name),
                kind,
            }
        })
        .collect();
    let path = if directory.relative_path.is_empty() {
        root.to_path_buf()
    } else {
        root.join(&directory.relative_path)
    };
    Listing {
        token: directory.token,
        path,
        children,
        read_error: directory.read_error,
        entry_errors: directory.entry_errors,
        fault: Fault {
            lost: directory.fault_lost,
            suspects: directory.fault_suspects,
        },
    }
}

fn snapshot(summary: &ScanSummary) -> ScanProgress {
    ScanProgress {
        files: summary.files,
        dirs: summary.dirs,
        bytes: summary.total_bytes,
        skipped: summary.skipped_dirs + summary.skipped_files,
    }
}

/// Tells the pool that a worker thread has exited, however it exits (also on a panic).
struct ExitGuard {
    shared: Arc<Shared>,
    index: usize,
}

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.shared.pool.worker_exited(self.index);
    }
}

fn worker(shared: Arc<Shared>, index: usize, sender: SyncSender<Listing>, cancel: CancelToken) {
    let _exit = ExitGuard {
        shared: Arc::clone(&shared),
        index,
    };
    loop {
        let (token, path) = {
            let mut queue = lock(&shared.queue);
            loop {
                if shared.abort.load(Ordering::Relaxed) || cancel.is_cancelled() {
                    return;
                }
                if let Some(job) = queue.dirs.pop() {
                    break job;
                }
                if queue.pending == 0 {
                    return;
                }
                queue = shared
                    .wake
                    .wait_timeout(queue, IDLE_POLL)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        };

        // One synchronized step: the scan is still going, and this worker is now inside a read.
        if !shared.pool.begin_read(index, &path) {
            return;
        }
        let (listing, subdirectories) = read_directory(token, path, &shared);
        shared.pool.end_read(index);
        // Send first: the parent's listing must precede its children's.
        if sender.send(listing).is_err() {
            return;
        }

        let mut queue = lock(&shared.queue);
        queue.pending += subdirectories.len();
        queue.dirs.extend(subdirectories);
        queue.pending -= 1;
        drop(queue);
        shared.wake.notify_all();
    }
}

/// Looks at the reads in progress (never holding the pool lock during I/O). A read that passed
/// `read_timeout` gets one immediate re-probe; a read that passed `hang_cap` ends the scan.
fn check_for_hung_reads(
    shared: &Shared,
    watch: &mut DeviceWatch,
    options: &ScanOptions,
    volume_id: VolumeId,
) -> Result<()> {
    let found = shared
        .pool
        .poll(Instant::now(), options.read_timeout, options.hang_cap);
    if let Some(path) = found.past_cap {
        if watch.probe_now()? {
            return Err(Error::DeviceLost {
                volume_id: volume_id.0,
            });
        }
        return Err(Error::io(
            path,
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "a directory read did not return within {} s",
                    options.hang_cap.as_secs_f32()
                ),
            ),
        ));
    }
    if found.probe && watch.probe_now()? {
        return Err(Error::DeviceLost {
            volume_id: volume_id.0,
        });
    }
    Ok(())
}

fn read_directory(token: u64, path: PathBuf, shared: &Shared) -> (Listing, Vec<(u64, PathBuf)>) {
    let mut subdirectories = Vec::new();
    let entries = match shared.fs.read_dir(&path) {
        Ok(entries) => entries,
        Err(error) => {
            let mut fault = Fault::default();
            fault.note(&error);
            let listing = Listing {
                token,
                path,
                children: Vec::new(),
                read_error: Some(error.to_string()),
                entry_errors: 0,
                fault,
            };
            return (listing, subdirectories);
        }
    };

    let mut children = Vec::new();
    let mut entry_errors = 0;
    let mut fault = Fault::default();
    for item in entries {
        let entry = match item {
            Ok(entry) => entry,
            Err(error) => {
                entry_errors += 1;
                fault.note(&error);
                continue;
            }
        };
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => {
                entry_errors += 1;
                fault.note(&error);
                continue;
            }
        };
        match kind {
            FileKind::Symlink | FileKind::Other => {}
            FileKind::Dir => {
                if entry.is_reparse_point() {
                    continue;
                }
                let child_token = shared.next_token.fetch_add(1, Ordering::Relaxed);
                subdirectories.push((child_token, entry.path().to_path_buf()));
                children.push(Child {
                    name: entry.name().to_os_string(),
                    kind: ChildKind::Dir { token: child_token },
                });
            }
            FileKind::File => {
                // On Windows this uses data from the directory listing (no extra syscall).
                let meta = match entry.metadata() {
                    Ok(metadata) => Some(FileMeta {
                        size: metadata.len,
                        modified: metadata.modified.map(unix_seconds),
                    }),
                    Err(error) => {
                        fault.note(&error);
                        None
                    }
                };
                children.push(Child {
                    name: entry.name().to_os_string(),
                    kind: ChildKind::File(meta),
                });
            }
        }
    }
    let listing = Listing {
        token,
        path,
        children,
        read_error: None,
        entry_errors,
        fault,
    };
    (listing, subdirectories)
}

pub(crate) fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease_guard::UncheckedLease;
    use crate::progress::NoProgress;
    use std::sync::Mutex;

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "elora-scan-{label}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, size: usize) {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![0_u8; size]).unwrap();
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Scans a directory as if it were a whole volume mounted there.
    trait ScanDir {
        fn scan_dir(
            &mut self,
            dir: &Path,
            options: &ScanOptions,
            progress: &dyn ProgressSink<ScanProgress>,
            cancel: &CancelToken,
            guard: &dyn ScanGuard,
        ) -> Result<ScanSummary>;
    }

    impl ScanDir for Index {
        fn scan_dir(
            &mut self,
            dir: &Path,
            options: &ScanOptions,
            progress: &dyn ProgressSink<ScanProgress>,
            cancel: &CancelToken,
            guard: &dyn ScanGuard,
        ) -> Result<ScanSummary> {
            let lease = crate::testutil::test_lease(self, dir);
            self.scan(&lease, Path::new(""), options, progress, cancel, guard)
        }
    }

    fn scan(index: &mut Index, root: &Path) -> Result<ScanSummary> {
        index.scan_dir(
            root,
            &ScanOptions::default(),
            &NoProgress,
            &CancelToken::new(),
            &UncheckedLease,
        )
    }

    fn count(index: &Index, sql: &str) -> i64 {
        index
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn sample_tree() -> TempTree {
        let tree = TempTree::new("sample");
        tree.write("photo.PNG", 20);
        tree.write("projects/app.rs", 10);
        tree.write("projects/notes.txt", 5);
        tree.write("projects/deep/summary.TXT", 2);
        tree.write(".hidden", 3);
        std::fs::create_dir_all(tree.0.join("empty")).unwrap();
        tree
    }

    #[test]
    fn scans_files_sizes_categories_and_subtree_totals() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();

        assert_eq!(summary.files, 5);
        assert_eq!(summary.dirs, 4); // root, projects, deep, empty
        assert_eq!(summary.total_bytes, 40);
        assert_eq!(summary.skipped_dirs + summary.skipped_files, 0);

        let root_total: (i64, i64) = index
            .connection()
            .query_row(
                "SELECT subtree_bytes, subtree_files FROM entries WHERE root_id = ?1 AND parent_id IS NULL",
                [summary.root_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(root_total, (40, 5));

        let projects: (i64, i64) = index
            .connection()
            .query_row(
                "SELECT subtree_bytes, subtree_files FROM entries WHERE name = 'projects'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(projects, (17, 3)); // app.rs + notes.txt + deep/summary.TXT

        let empty: (i64, i64) = index
            .connection()
            .query_row(
                "SELECT subtree_bytes, subtree_files FROM entries WHERE name = 'empty'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(empty, (0, 0));

        let (extension, category): (String, String) = index
            .connection()
            .query_row(
                "SELECT extension, category FROM entries WHERE name = 'photo.PNG'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((extension.as_str(), category.as_str()), ("png", "image"));
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name = 'summary.TXT' AND extension = 'txt'"
            ),
            1
        );
    }

    #[test]
    fn includes_hidden_files_and_records_the_scan() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name = '.hidden'"
            ),
            1
        );

        let (status, files, bytes): (String, i64, i64) = index
            .connection()
            .query_row(
                "SELECT status, file_count, total_bytes FROM scans WHERE id = ?1",
                [summary.scan_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((status.as_str(), files, bytes), ("completed", 5, 40));
    }

    #[test]
    fn rebuilds_paths_and_lists_the_largest_files() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();

        let largest = index.largest_files(summary.root_id, 2).unwrap();
        assert_eq!(largest.len(), 2);
        assert_eq!(largest[0].path, PathBuf::from("photo.PNG"));
        assert_eq!(largest[0].bytes, 20);
        assert_eq!(largest[1].path, Path::new("projects").join("app.rs"));
        assert_eq!(largest[1].bytes, 10);
    }

    #[test]
    fn rescanning_replaces_old_rows_instead_of_duplicating_them() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let first = scan(&mut index, &tree.0).unwrap();

        std::fs::remove_file(tree.0.join("photo.PNG")).unwrap();
        tree.write("new.bin", 7);
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(first.root_id, second.root_id);
        assert_ne!(first.scan_id, second.scan_id);
        assert_eq!(count(&index, "SELECT COUNT(*) FROM roots"), 1);
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name = 'photo.PNG'"
            ),
            0
        );
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name = 'new.bin'"
            ),
            1
        );
        assert_eq!(second.total_bytes, 40 - 20 + 7);
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE parent_id IS NULL"
            ),
            1
        );
    }

    #[test]
    fn cancelling_before_the_scan_changes_nothing() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = index.scan_dir(
            &tree.0,
            &ScanOptions::default(),
            &NoProgress,
            &cancel,
            &UncheckedLease,
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(count(&index, "SELECT COUNT(*) FROM entries"), 0);
        assert_eq!(count(&index, "SELECT COUNT(*) FROM scans"), 0);
    }

    #[test]
    fn cancelling_midway_keeps_the_previous_index_and_marks_the_scan() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let before = scan(&mut index, &tree.0).unwrap();

        for number in 0..50 {
            tree.write(&format!("bulk/file{number}.dat"), 1);
        }
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        let sink = move |_: ScanProgress| trigger.cancel();
        let options = ScanOptions {
            threads: 1,
            progress_interval: 1,
            ..ScanOptions::default()
        };
        let result = index.scan_dir(&tree.0, &options, &sink, &cancel, &UncheckedLease);
        assert!(matches!(result, Err(Error::Cancelled)));

        // The old index is intact: still 5 files, none of the bulk files.
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE is_dir = 0"),
            5
        );
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name LIKE 'file%'"
            ),
            0
        );
        let old_status: String = index
            .connection()
            .query_row(
                "SELECT status FROM scans WHERE id = ?1",
                [before.scan_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_status, "completed");
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM scans WHERE status = 'cancelled'"
            ),
            1
        );
    }

    #[test]
    fn reports_progress_ending_with_the_final_totals() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let reports = Mutex::new(Vec::new());
        let sink = |progress: ScanProgress| reports.lock().unwrap().push(progress);
        let options = ScanOptions {
            threads: 2,
            progress_interval: 1,
            ..ScanOptions::default()
        };
        let summary = index
            .scan_dir(
                &tree.0,
                &options,
                &sink,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();

        let reports = reports.lock().unwrap();
        assert!(reports.len() > 1);
        let last = reports.last().unwrap();
        assert_eq!(last.files, summary.files);
        assert_eq!(last.dirs, summary.dirs);
        assert_eq!(last.bytes, summary.total_bytes);
        assert!(
            reports
                .windows(2)
                .all(|pair| pair[0].files <= pair[1].files)
        );
    }

    #[test]
    fn serial_and_parallel_scans_agree() {
        let tree = sample_tree();
        for number in 0..40 {
            tree.write(&format!("many/sub{}/f{number}.log", number % 7), number + 1);
        }
        let mut serial = Index::open_in_memory().unwrap();
        let mut parallel = Index::open_in_memory().unwrap();
        let one = ScanOptions {
            threads: 1,
            ..ScanOptions::default()
        };
        let many = ScanOptions {
            threads: 4,
            ..ScanOptions::default()
        };
        let a = serial
            .scan_dir(
                &tree.0,
                &one,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        let b = parallel
            .scan_dir(
                &tree.0,
                &many,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        assert_eq!(
            (a.files, a.dirs, a.total_bytes),
            (b.files, b.dirs, b.total_bytes)
        );
    }

    #[test]
    fn rejects_missing_roots_and_file_roots() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        assert!(scan(&mut index, &tree.0.join("missing")).is_err());
        assert!(scan(&mut index, &tree.0.join("photo.PNG")).is_err());
        assert_eq!(count(&index, "SELECT COUNT(*) FROM scans"), 0);
    }

    #[test]
    fn a_stale_running_scan_of_the_same_volume_is_marked_failed_by_the_next_scan() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();
        // A scan of this volume that nobody is running any more (its process died).
        index
            .test_execute(
                "INSERT INTO scans (root_id, started_at)
                 SELECT id, 0 FROM roots WHERE relative_path = ''",
                &[],
            )
            .unwrap();
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM scans WHERE status = 'running'"
            ),
            1
        );

        scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM scans WHERE status = 'running'"
            ),
            0
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM scans WHERE status = 'failed'"),
            1
        );
    }

    #[test]
    fn a_scan_never_touches_the_running_scans_of_other_volumes() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        index
            .test_batch(
                "INSERT INTO volumes (id, confidence, first_seen_at, last_seen_at) VALUES (1, 'weak', 0, 0);
                 INSERT INTO roots (volume_id, relative_path, added_at) VALUES (1, 'x', 0);",
            )
            .unwrap();
        index
            .test_execute("INSERT INTO scans (root_id, started_at) VALUES (1, 0)", &[])
            .unwrap();

        scan(&mut index, &tree.0).unwrap();

        // Volume 1 is still being scanned, as far as this scan can tell.
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM scans WHERE id = 1 AND status = 'running'"
            ),
            1
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM scans WHERE status = 'failed'"),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_neither_followed_nor_counted() {
        let tree = sample_tree();
        std::os::unix::fs::symlink(tree.0.join("projects"), tree.0.join("link_to_dir")).unwrap();
        std::os::unix::fs::symlink(tree.0.join("photo.PNG"), tree.0.join("link_to_file")).unwrap();
        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();
        assert_eq!(summary.files, 5);
        assert_eq!(summary.total_bytes, 40);
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name LIKE 'link_to%'"
            ),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directories_are_counted_and_reported_with_their_path() {
        use std::os::unix::fs::PermissionsExt;
        let tree = sample_tree();
        let locked = tree.0.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("secret.txt"), b"x").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let enforced = std::fs::read_dir(&locked).is_err();

        let mut index = Index::open_in_memory().unwrap();
        let result = scan(&mut index, &tree.0);
        // Restore permissions so the temp directory can be removed.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let summary = result.unwrap();

        if !enforced {
            return; // running as root: permissions are not enforced here
        }
        assert_eq!(summary.skipped_dirs, 1);
        assert_eq!(summary.skipped_paths.len(), 1);
        assert_eq!(summary.skipped_paths[0].0, locked);
        assert_eq!(summary.files, 5);
    }

    #[test]
    fn deep_and_wide_trees_are_scanned_completely_on_every_thread_count() {
        let tree = TempTree::new("shape");
        // 30 levels deep, plus 60 sibling directories with files.
        let mut deep = String::new();
        for level in 0..30 {
            deep.push_str(&format!("level{level}/"));
        }
        tree.write(&format!("{deep}bottom.bin"), 11);
        for number in 0..60 {
            tree.write(&format!("wide/dir{number}/a.txt"), 1);
            tree.write(&format!("wide/dir{number}/b.txt"), 2);
        }
        for threads in [1, 2, 3, 8] {
            let mut index = Index::open_in_memory().unwrap();
            let options = ScanOptions {
                threads,
                ..ScanOptions::default()
            };
            let summary = index
                .scan_dir(
                    &tree.0,
                    &options,
                    &NoProgress,
                    &CancelToken::new(),
                    &UncheckedLease,
                )
                .unwrap();
            assert_eq!(summary.files, 121, "threads={threads}");
            assert_eq!(summary.dirs, 1 + 30 + 1 + 60, "threads={threads}");
            assert_eq!(summary.total_bytes, 11 + 60 * 3, "threads={threads}");
            let deepest = index.largest_files(summary.root_id, 1).unwrap();
            assert_eq!(deepest[0].bytes, 11);
            assert!(deepest[0].path.ends_with("bottom.bin"));
        }
    }

    #[test]
    fn repeated_parallel_scans_never_hang_or_lose_entries() {
        let tree = TempTree::new("repeat");
        for number in 0..200 {
            tree.write(
                &format!("d{}/e{}/f{number}.dat", number % 13, number % 5),
                3,
            );
        }
        for round in 0..30 {
            let mut index = Index::open_in_memory().unwrap();
            let options = ScanOptions {
                threads: 6,
                ..ScanOptions::default()
            };
            let summary = index
                .scan_dir(
                    &tree.0,
                    &options,
                    &NoProgress,
                    &CancelToken::new(),
                    &UncheckedLease,
                )
                .unwrap();
            assert_eq!(summary.files, 200, "round {round}");
            assert_eq!(summary.total_bytes, 600, "round {round}");
        }
    }

    #[test]
    fn cancelling_a_large_parallel_scan_terminates_promptly() {
        let tree = TempTree::new("cancel-large");
        for number in 0..600 {
            tree.write(&format!("d{}/f{number}.dat", number % 40), 1);
        }
        let mut index = Index::open_in_memory().unwrap();
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        let sink = move |_: ScanProgress| trigger.cancel();
        let options = ScanOptions {
            threads: 4,
            progress_interval: 10,
            ..ScanOptions::default()
        };
        let result = index.scan_dir(&tree.0, &options, &sink, &cancel, &UncheckedLease);
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(count(&index, "SELECT COUNT(*) FROM entries"), 0);
    }

    // ---- incremental rescan ----

    use crate::index::{Change, ChangeKind as Kind};

    fn changes(index: &Index, summary: &ScanSummary) -> Vec<Change> {
        let mut changes = index.changes_of_scan(summary.scan_id).unwrap();
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        changes
    }

    fn entry_ids(index: &Index) -> Vec<(String, i64)> {
        let mut statement = index
            .connection()
            .prepare("SELECT name, id FROM entries ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    }

    fn subtree(index: &Index, name: &str) -> (i64, i64) {
        index
            .connection()
            .query_row(
                "SELECT subtree_bytes, subtree_files FROM entries WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn the_scan_dir_helper_passes_the_guard_through() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let stale = |_: &VolumeLease| LeaseVerdict::Stale;

        let error = index
            .scan_dir(
                &tree.0,
                &ScanOptions::default(),
                &NoProgress,
                &CancelToken::new(),
                &stale,
            )
            .unwrap_err();

        assert!(matches!(error, Error::LeaseStale { .. }), "{error:?}");
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM scans WHERE status = 'interrupted' AND interrupt_reason = 'lease_stale'"
            ),
            1
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries"),
            0,
            "nothing was committed"
        );
    }

    #[test]
    fn the_first_scan_is_a_baseline_without_changes() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let first = scan(&mut index, &tree.0).unwrap();
        assert!(first.first_scan);
        assert_eq!(first.changes, ChangeCounts::default());
        assert_eq!(count(&index, "SELECT COUNT(*) FROM changes"), 0);
    }

    #[test]
    fn an_unchanged_rescan_records_nothing_and_rewrites_nothing() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        let first = scan(&mut index, &tree.0).unwrap();
        let ids_before = entry_ids(&index);

        let second = scan(&mut index, &tree.0).unwrap();
        assert!(!second.first_scan);
        assert_eq!(second.changes, ChangeCounts::default());
        assert_eq!(count(&index, "SELECT COUNT(*) FROM changes"), 0);
        assert_eq!(entry_ids(&index), ids_before, "row ids must be stable");
        // Untouched rows still point at the scan that wrote them.
        assert_eq!(
            count(
                &index,
                &format!(
                    "SELECT COUNT(*) FROM entries WHERE last_seen_scan != {}",
                    first.scan_id
                )
            ),
            0
        );
        assert_eq!(
            (second.files, second.dirs, second.total_bytes),
            (first.files, first.dirs, first.total_bytes)
        );
    }

    #[test]
    fn detects_added_removed_and_modified_files() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        std::fs::remove_file(tree.0.join("photo.PNG")).unwrap(); // -20
        tree.write("projects/new.bin", 7); // +7
        tree.write("projects/app.rs", 25); // 10 -> 25
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            second.changes,
            ChangeCounts {
                added: 1,
                removed: 1,
                modified: 1
            }
        );
        let found = changes(&index, &second);
        assert_eq!(found.len(), 3);
        let by_name = |name: &str| found.iter().find(|c| c.path.ends_with(name)).unwrap();
        assert_eq!(by_name("photo.PNG").kind, Kind::Removed);
        assert_eq!(
            (by_name("photo.PNG").old_size, by_name("photo.PNG").new_size),
            (Some(20), None)
        );
        assert_eq!(by_name("new.bin").kind, Kind::Added);
        assert_eq!(
            (by_name("new.bin").old_size, by_name("new.bin").new_size),
            (None, Some(7))
        );
        assert_eq!(by_name("app.rs").kind, Kind::Modified);
        assert_eq!(
            (by_name("app.rs").old_size, by_name("app.rs").new_size),
            (Some(10), Some(25))
        );
        assert!(found.iter().all(|c| !c.is_dir));
        assert_eq!(second.total_bytes, 40 - 20 + 7 + 15);
    }

    #[test]
    fn a_changed_modification_time_alone_counts_as_modified() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(tree.0.join("photo.PNG"))
            .unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        drop(file);

        let second = scan(&mut index, &tree.0).unwrap();
        assert_eq!(
            second.changes,
            ChangeCounts {
                added: 0,
                removed: 0,
                modified: 1
            }
        );
        let found = changes(&index, &second);
        assert_eq!((found[0].old_size, found[0].new_size), (Some(20), Some(20)));
    }

    #[test]
    fn a_new_directory_is_one_change_with_its_subtree_size() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        for number in 0..30 {
            tree.write(&format!("fresh/inner/f{number}.dat"), 10);
        }
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            second.changes,
            ChangeCounts {
                added: 1,
                removed: 0,
                modified: 0
            }
        );
        let found = changes(&index, &second);
        assert_eq!(found.len(), 1);
        assert!(found[0].is_dir);
        assert!(found[0].path.ends_with("fresh"));
        assert_eq!(found[0].new_size, Some(300));
        // The rows themselves exist.
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name LIKE 'f%.dat'"
            ),
            30
        );
        assert_eq!(subtree(&index, "fresh"), (300, 30));
    }

    #[test]
    fn a_removed_directory_is_one_change_and_its_rows_disappear() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        std::fs::remove_dir_all(tree.0.join("projects")).unwrap(); // 17 bytes, 3 files
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            second.changes,
            ChangeCounts {
                added: 0,
                removed: 1,
                modified: 0
            }
        );
        let found = changes(&index, &second);
        assert!(found[0].is_dir);
        assert!(found[0].path.ends_with("projects"));
        assert_eq!(found[0].old_size, Some(17));
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name IN ('projects','deep','app.rs','notes.txt','summary.TXT')"
            ),
            0
        );
        assert_eq!(second.total_bytes, 23);
    }

    #[test]
    fn ancestor_totals_follow_a_deep_change_and_siblings_stay_put() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        tree.write("projects/deep/summary.TXT", 102); // 2 -> 102
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(subtree(&index, "deep"), (102, 1));
        assert_eq!(subtree(&index, "projects"), (117, 3));
        let root: (i64, i64) = index
            .connection()
            .query_row(
                "SELECT subtree_bytes, subtree_files FROM entries WHERE parent_id IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(root, (140, 5));
        assert_eq!(subtree(&index, "empty"), (0, 0));
        assert_eq!(second.total_bytes, 140);
    }

    #[test]
    fn a_file_replaced_by_a_directory_of_the_same_name_is_removed_and_added() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        std::fs::remove_file(tree.0.join("photo.PNG")).unwrap();
        tree.write("photo.PNG/inside.txt", 4);
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(
            second.changes,
            ChangeCounts {
                added: 1,
                removed: 1,
                modified: 0
            }
        );
        let found = changes(&index, &second);
        assert!(found.iter().any(|c| c.kind == Kind::Removed && !c.is_dir));
        assert!(
            found
                .iter()
                .any(|c| c.kind == Kind::Added && c.is_dir && c.new_size == Some(4))
        );
    }

    #[test]
    fn cancelling_an_incremental_scan_keeps_rows_and_change_history() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();
        tree.write("extra.bin", 5);
        let history = scan(&mut index, &tree.0).unwrap();
        assert_eq!(history.changes.added, 1);

        std::fs::remove_file(tree.0.join("photo.PNG")).unwrap();
        for number in 0..40 {
            tree.write(&format!("burst/f{number}.dat"), 1);
        }
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        let sink = move |_: ScanProgress| trigger.cancel();
        let options = ScanOptions {
            threads: 1,
            progress_interval: 1,
            ..ScanOptions::default()
        };
        assert!(matches!(
            index.scan_dir(&tree.0, &options, &sink, &cancel, &UncheckedLease),
            Err(Error::Cancelled)
        ));

        // photo.PNG is still in the index, nothing from the cancelled run was kept.
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name = 'photo.PNG'"
            ),
            1
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE name = 'burst'"),
            0
        );
        assert_eq!(count(&index, "SELECT COUNT(*) FROM changes"), 1);

        // A later full run still sees the right differences.
        let after = scan(&mut index, &tree.0).unwrap();
        assert_eq!(
            after.changes,
            ChangeCounts {
                added: 1,
                removed: 1,
                modified: 0
            }
        );
    }

    #[test]
    fn parallel_rescans_find_exactly_the_same_changes_as_serial_ones() {
        let tree = sample_tree();
        for number in 0..80 {
            tree.write(&format!("bulk/d{}/f{number}.dat", number % 9), number + 1);
        }
        let mut serial = Index::open_in_memory().unwrap();
        let mut parallel = Index::open_in_memory().unwrap();
        let one = ScanOptions {
            threads: 1,
            ..ScanOptions::default()
        };
        let many = ScanOptions {
            threads: 6,
            ..ScanOptions::default()
        };
        serial
            .scan_dir(
                &tree.0,
                &one,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        parallel
            .scan_dir(
                &tree.0,
                &many,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();

        for number in 0..80 {
            match number % 4 {
                0 => {
                    std::fs::remove_file(tree.0.join(format!("bulk/d{}/f{number}.dat", number % 9)))
                        .unwrap()
                }
                1 => tree.write(&format!("bulk/d{}/f{number}.dat", number % 9), 500),
                2 => tree.write(&format!("bulk/new{}/g{number}.dat", number % 3), 3),
                _ => {}
            }
        }
        let a = serial
            .scan_dir(
                &tree.0,
                &one,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        let b = parallel
            .scan_dir(
                &tree.0,
                &many,
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        assert_eq!(a.changes, b.changes);
        assert_eq!(
            (a.files, a.dirs, a.total_bytes),
            (b.files, b.dirs, b.total_bytes)
        );
        assert_eq!(changes(&serial, &a), changes(&parallel, &b));
        assert_eq!(a.changes.removed, 20);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_keeps_its_stored_rows_and_totals() {
        use std::os::unix::fs::PermissionsExt;
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        let locked = tree.0.join("projects");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let enforced = std::fs::read_dir(&locked).is_err();
        let second = scan(&mut index, &tree.0);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let second = second.unwrap();

        if !enforced {
            return; // running as root: permissions are not enforced here
        }
        assert_eq!(second.skipped_dirs, 1);
        assert_eq!(
            second.changes,
            ChangeCounts::default(),
            "unreadable is not removed"
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"),
            1
        );
        assert_eq!(subtree(&index, "projects"), (17, 3));
        assert_eq!((second.files, second.total_bytes), (5, 40));
    }

    // Windows counterparts for the three Unix-only filesystem scenarios (A4b-3).
    //
    // A scenario that cannot run (no symlink privilege, no effective deny ACL) prints `SKIP`
    // and passes, unless `ELORA_REQUIRE_PRIVILEGED=1` is set: then the skip is a failure, so a
    // run that must prove these scenarios cannot pass while skipping them.

    /// Reports a scenario that cannot run here. Panics when `ELORA_REQUIRE_PRIVILEGED=1`.
    #[cfg(windows)]
    fn skip_or_fail(reason: &str) {
        assert!(
            std::env::var("ELORA_REQUIRE_PRIVILEGED").as_deref() != Ok("1"),
            "ELORA_REQUIRE_PRIVILEGED=1, but the scenario cannot run: {reason}"
        );
        eprintln!("SKIP: {reason}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_symbolic_links_are_neither_followed_nor_counted() {
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let tree = sample_tree();
        if let Err(error) = symlink_dir(tree.0.join("projects"), tree.0.join("link_to_dir")) {
            skip_or_fail(&format!(
                "directory symlink privilege is unavailable: {error}"
            ));
            return;
        }
        if let Err(error) = symlink_file(tree.0.join("photo.PNG"), tree.0.join("link_to_file")) {
            skip_or_fail(&format!("file symlink privilege is unavailable: {error}"));
            return;
        }

        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();
        assert_eq!(summary.files, 5);
        assert_eq!(summary.total_bytes, 40);
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name LIKE 'link_to%'"
            ),
            0
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"),
            1
        );
    }

    /// Junctions need no privilege (`mklink /J`), so this scenario always runs.
    #[cfg(windows)]
    #[test]
    fn windows_junctions_are_neither_followed_nor_counted() {
        use std::process::Command;

        let tree = sample_tree();
        let outside = TempTree::new("junction-target");
        outside.write("far/big.bin", 1000);
        let junction = |link: &str, target: &Path| {
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(tree.0.join(link))
                .arg(target)
                .output()
        };
        // One junction leaves the tree, one points back into it (a loop would double-count).
        for (link, target) in [
            ("junction_outside", outside.0.clone()),
            ("junction_inside", tree.0.join("projects")),
        ] {
            match junction(link, &target) {
                Ok(output) if output.status.success() => {}
                other => {
                    skip_or_fail(&format!("mklink /J failed for {link}: {other:?}"));
                    return;
                }
            }
        }

        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();
        assert_eq!(summary.files, 5, "a junction must not add files");
        assert_eq!(summary.total_bytes, 40, "a junction must not add bytes");
        assert_eq!(
            count(
                &index,
                "SELECT COUNT(*) FROM entries WHERE name LIKE 'junction_%' OR name = 'big.bin'"
            ),
            0
        );
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"),
            1,
            "the real directory is indexed exactly once"
        );
        // `TempTree` removes `tree` recursively on drop: take the junctions out first, so that
        // nothing outside the tree can be touched through them.
        for link in ["junction_outside", "junction_inside"] {
            let _ = std::fs::remove_dir(tree.0.join(link));
        }
    }

    #[cfg(windows)]
    struct DeniedDirectory {
        path: PathBuf,
        identity: String,
    }

    #[cfg(windows)]
    impl DeniedDirectory {
        fn try_new(path: &Path) -> Option<Self> {
            use std::process::Command;

            let identity = match Command::new("whoami").output() {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_owned()
                }
                other => {
                    skip_or_fail(&format!("whoami could not identify the user: {other:?}"));
                    return None;
                }
            };
            // `output()`, not `status()`: icacls writes in the console's OEM code page, which would
            // otherwise land in the test log as mojibake.
            let denied = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{identity}:(OI)(CI)(RX)"))
                .output();
            if !matches!(&denied, Ok(output) if output.status.success()) {
                let code = denied.as_ref().map_or_else(
                    |error| error.to_string(),
                    |output| output.status.to_string(),
                );
                skip_or_fail(&format!(
                    "icacls could not apply a read/execute deny ACL ({code})"
                ));
                return None;
            }
            let guard = Self {
                path: path.to_path_buf(),
                identity,
            };
            if std::fs::read_dir(path).is_ok() {
                // The deny ACE is removed when the guard drops, before the verdict.
                drop(guard);
                skip_or_fail("the current Windows token can still read the denied directory");
                return None;
            }
            Some(guard)
        }
    }

    #[cfg(windows)]
    impl Drop for DeniedDirectory {
        fn drop(&mut self) {
            use std::process::Command;
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.identity)
                .output();
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_unreadable_directories_are_counted_and_reported_with_their_path() {
        let tree = sample_tree();
        let locked = tree.0.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("secret.txt"), b"x").unwrap();
        let Some(_acl) = DeniedDirectory::try_new(&locked) else {
            return;
        };

        let mut index = Index::open_in_memory().unwrap();
        let summary = scan(&mut index, &tree.0).unwrap();
        assert_eq!(summary.skipped_dirs, 1);
        assert_eq!(summary.skipped_paths.len(), 1);
        assert_eq!(summary.skipped_paths[0].0, locked);
        assert_eq!(summary.files, 5);
    }

    #[cfg(windows)]
    #[test]
    fn windows_unreadable_directories_keep_their_stored_rows_and_totals() {
        let tree = sample_tree();
        let mut index = Index::open_in_memory().unwrap();
        scan(&mut index, &tree.0).unwrap();

        let locked = tree.0.join("projects");
        let Some(_acl) = DeniedDirectory::try_new(&locked) else {
            return;
        };
        let second = scan(&mut index, &tree.0).unwrap();

        assert_eq!(second.skipped_dirs, 1);
        assert_eq!(second.changes, ChangeCounts::default());
        assert_eq!(
            count(&index, "SELECT COUNT(*) FROM entries WHERE name = 'app.rs'"),
            1
        );
        assert_eq!(subtree(&index, "projects"), (17, 3));
        assert_eq!((second.files, second.total_bytes), (5, 40));
    }
}
