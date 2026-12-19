//! Duplicate file detection on top of the index.
//!
//! Three stages, each discarding files that cannot have a twin:
//! 1. **Size** (from the index, no disk access): only sizes shared by 2+ files.
//! 2. **Quick hash**: BLAKE3 of the first and last 4 KiB (the whole file when it
//!    is at most 8 KiB). Files whose quick hash is unique are dropped.
//! 3. **Full hash**: BLAKE3 of the whole content, only for survivors.
//!
//! Duplicates are decided by the 256-bit BLAKE3 hash (no byte-by-byte compare).
//! A file whose size on disk no longer matches the index, or that cannot be
//! opened, is skipped and counted instead of producing a false group.
//!
//! Hard links: files that are the same physical data (same file id) are merged
//! into one copy before hashing, so they are neither re-read nor counted as
//! reclaimable space. Links located outside the scanned root are not visible.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use crate::fs::{FileId, Fs, FsFile};
use crate::index::Index;
use crate::index::queries::PathResolver;
use crate::progress::{CancelToken, ProgressSink};
use crate::volume::registry::VolumeLease;
use crate::{Error, Result};

const SAMPLE: u64 = 4096;
const CHUNK: usize = 1 << 20;
/// Longest list of skipped files kept in a report (for diagnostics).
pub const MAX_SKIPPED_PATHS: usize = 50;
const CHANGED_REASON: &str = "size differs from the index (changed since the scan)";
const POLL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug)]
pub struct DuplicateOptions {
    /// Files smaller than this are ignored. Empty files are never duplicates.
    pub min_size: u64,
    /// Hashing threads. `0` = number of CPUs.
    pub threads: usize,
}

impl Default for DuplicateOptions {
    fn default() -> Self {
        Self {
            min_size: 64 * 1024,
            threads: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateStage {
    Collecting,
    QuickHash,
    /// Looking up file ids of the quick-hash survivors (hard-link detection).
    Identity,
    FullHash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplicateProgress {
    pub stage: DuplicateStage,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_read: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateFile {
    /// One path of this physical copy (the first by path).
    pub path: PathBuf,
    /// Other paths that are hard links to the same data (inside the scanned root), sorted.
    pub also_linked: Vec<PathBuf>,
    /// Unix seconds from the index; useful to choose which copy to keep.
    pub modified: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub size: u64,
    /// BLAKE3 of the content (quick hash is never reported), lowercase hex.
    pub hash: String,
    /// Two or more distinct physical copies, sorted by path.
    pub files: Vec<DuplicateFile>,
}

impl DuplicateGroup {
    /// Space freed by keeping one physical copy.
    pub fn reclaimable_bytes(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuplicateStats {
    /// Files sharing their size with at least one other file.
    pub candidates: u64,
    pub quick_hashed: u64,
    pub full_hashed: u64,
    pub bytes_read: u64,
    /// Could not be opened or read (in use, permissions, deleted).
    pub unreadable: u64,
    /// Size on disk differs from the index (the index is stale for this file).
    pub changed: u64,
    /// Paths merged into another path because they are hard links to the same data.
    pub hard_link_aliases: u64,
    /// Sets of identical files that were all hard links of one physical file.
    pub hard_link_only_sets: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateReport {
    /// Largest reclaimable space first.
    pub groups: Vec<DuplicateGroup>,
    pub stats: DuplicateStats,
    /// Up to [`MAX_SKIPPED_PATHS`] files that could not be checked, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
}

impl DuplicateReport {
    pub fn reclaimable_bytes(&self) -> u64 {
        self.groups
            .iter()
            .map(DuplicateGroup::reclaimable_bytes)
            .sum()
    }
}

struct Candidate {
    path: PathBuf,
    size: u64,
    modified: Option<i64>,
}

enum Outcome {
    Hashed { hash: [u8; 32], complete: bool },
    Unreadable(String),
    Changed,
}

enum Feed {
    Done,
    Short,
    Cancelled,
}

impl Index {
    /// Finds duplicate files among the indexed files of `root_id`.
    ///
    /// The lease says where the volume is mounted right now (the index stores only
    /// volume-relative paths); the root must belong to the leased volume. Paths in
    /// the report are absolute under that mount point.
    ///
    /// Reads only the index and the files themselves; hashing runs on worker
    /// threads, the database is used on the calling thread before they start.
    pub fn find_duplicates(
        &self,
        lease: &VolumeLease,
        root_id: i64,
        options: &DuplicateOptions,
        progress: &dyn ProgressSink<DuplicateProgress>,
        cancel: &CancelToken,
    ) -> Result<DuplicateReport> {
        let threads = if options.threads == 0 {
            std::thread::available_parallelism().map_or(1, |count| count.get())
        } else {
            options.threads
        }
        .max(1);

        let root = self.root(root_id)?.ok_or(Error::RootNotInVolume {
            root_id,
            volume_id: lease.volume_id.0,
        })?;
        if root.volume_id != lease.volume_id {
            return Err(Error::RootNotInVolume {
                root_id,
                volume_id: lease.volume_id.0,
            });
        }

        report(progress, DuplicateStage::Collecting, 0, 0, 0);
        let candidates = self.collect_candidates(lease, root_id, options.min_size, cancel)?;
        let mut stats = DuplicateStats {
            candidates: candidates.len() as u64,
            ..DuplicateStats::default()
        };
        let bytes_read = AtomicU64::new(0);
        let fs: &dyn Fs = self.fs().as_ref();

        // Stage 2: quick hash of every candidate.
        let order = by_path(&candidates, (0..candidates.len()).collect());
        let quick = run_parallel(
            &order,
            threads,
            cancel,
            progress,
            DuplicateStage::QuickHash,
            &bytes_read,
            |&index, buffer| {
                let candidate = &candidates[index];
                quick_hash(fs, candidate, buffer, &bytes_read, cancel)
            },
        )?;

        let mut skipped: Vec<(PathBuf, String)> = Vec::new();
        let mut note_skipped = |path: &Path, reason: &str| {
            if skipped.len() < MAX_SKIPPED_PATHS {
                skipped.push((path.to_path_buf(), reason.to_string()));
            }
        };

        let mut groups_by_key: HashMap<(u64, [u8; 32]), Vec<usize>> = HashMap::new();
        let mut complete_keys: HashMap<(u64, [u8; 32]), bool> = HashMap::new();
        for (&index, outcome) in order.iter().zip(&quick) {
            stats.quick_hashed += 1;
            match outcome {
                Outcome::Hashed { hash, complete } => {
                    let key = (candidates[index].size, *hash);
                    groups_by_key.entry(key).or_default().push(index);
                    complete_keys.insert(key, *complete);
                }
                Outcome::Unreadable(reason) => {
                    stats.unreadable += 1;
                    note_skipped(&candidates[index].path, reason);
                }
                Outcome::Changed => {
                    stats.changed += 1;
                    note_skipped(&candidates[index].path, CHANGED_REASON);
                }
            }
        }
        let quick_groups: Vec<((u64, [u8; 32]), Vec<usize>)> = groups_by_key
            .into_iter()
            .filter(|(_, members)| members.len() >= 2)
            .collect();

        // Hard-link detection, only for the survivors of the quick hash.
        let survivors = by_path(
            &candidates,
            quick_groups
                .iter()
                .flat_map(|(_, members)| members.iter().copied())
                .collect(),
        );
        let file_ids = run_parallel(
            &survivors,
            threads,
            cancel,
            progress,
            DuplicateStage::Identity,
            &bytes_read,
            |&index, _| Ok(fs.file_id(&candidates[index].path).ok()),
        )?;
        let id_of: HashMap<usize, FileId> = survivors
            .iter()
            .zip(file_ids)
            .filter_map(|(&index, id)| id.map(|id| (index, id)))
            .collect();

        let mut finished: Vec<(u64, [u8; 32], Vec<usize>)> = Vec::new();
        let mut to_confirm: Vec<usize> = Vec::new();
        // Representative -> other hard links to the same data.
        let mut aliases_of: HashMap<usize, Vec<usize>> = HashMap::new();
        for (key, mut members) in quick_groups {
            members.sort_by(|&a, &b| candidates[a].path.cmp(&candidates[b].path));
            let mut primaries: Vec<usize> = Vec::new();
            let mut primary_of: HashMap<FileId, usize> = HashMap::new();
            for index in members {
                match id_of.get(&index) {
                    Some(id) => match primary_of.get(id) {
                        Some(&primary) => {
                            aliases_of.entry(primary).or_default().push(index);
                            stats.hard_link_aliases += 1;
                        }
                        None => {
                            primary_of.insert(*id, index);
                            primaries.push(index);
                        }
                    },
                    None => primaries.push(index),
                }
            }
            if primaries.len() < 2 {
                stats.hard_link_only_sets += 1;
                continue;
            }
            if complete_keys.get(&key).copied().unwrap_or(false) {
                finished.push((key.0, key.1, primaries));
            } else {
                to_confirm.extend(primaries);
            }
        }

        // Stage 3: full hash of one representative per physical file.
        let order = by_path(&candidates, to_confirm);
        let full = run_parallel(
            &order,
            threads,
            cancel,
            progress,
            DuplicateStage::FullHash,
            &bytes_read,
            |&index, buffer| {
                let candidate = &candidates[index];
                full_hash(fs, candidate, buffer, &bytes_read, cancel)
            },
        )?;
        let mut confirmed: HashMap<(u64, [u8; 32]), Vec<usize>> = HashMap::new();
        for (&index, outcome) in order.iter().zip(&full) {
            stats.full_hashed += 1;
            match outcome {
                Outcome::Hashed { hash, .. } => {
                    confirmed
                        .entry((candidates[index].size, *hash))
                        .or_default()
                        .push(index);
                }
                Outcome::Unreadable(reason) => {
                    stats.unreadable += 1;
                    note_skipped(&candidates[index].path, reason);
                }
                Outcome::Changed => {
                    stats.changed += 1;
                    note_skipped(&candidates[index].path, CHANGED_REASON);
                }
            }
        }
        for ((size, hash), members) in confirmed {
            if members.len() >= 2 {
                finished.push((size, hash, members));
            }
        }
        stats.bytes_read = bytes_read.load(Ordering::Relaxed);

        let mut groups: Vec<DuplicateGroup> = finished
            .into_iter()
            .map(|(size, hash, members)| {
                let mut files: Vec<DuplicateFile> = members
                    .into_iter()
                    .map(|index| {
                        let mut also_linked: Vec<PathBuf> = aliases_of
                            .get(&index)
                            .map(|aliases| {
                                aliases
                                    .iter()
                                    .map(|&a| candidates[a].path.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        also_linked.sort();
                        DuplicateFile {
                            path: candidates[index].path.clone(),
                            also_linked,
                            modified: candidates[index].modified,
                        }
                    })
                    .collect();
                files.sort_by(|a, b| a.path.cmp(&b.path));
                DuplicateGroup {
                    size,
                    hash: blake3::Hash::from_bytes(hash).to_hex().to_string(),
                    files,
                }
            })
            .collect();
        groups.sort_by(|a, b| {
            b.reclaimable_bytes()
                .cmp(&a.reclaimable_bytes())
                .then(b.size.cmp(&a.size))
                .then_with(|| a.files[0].path.cmp(&b.files[0].path))
        });
        Ok(DuplicateReport {
            groups,
            stats,
            skipped,
        })
    }

    /// Stage 1: files whose size is shared with at least one other file.
    fn collect_candidates(
        &self,
        lease: &VolumeLease,
        root_id: i64,
        min_size: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>> {
        let min_size = crate::index::to_sql_integer(min_size.max(1))?;
        let mut statement = self.connection().prepare(
            "SELECT e.parent_id, e.name, e.size, e.modified
             FROM entries e
             JOIN (SELECT size FROM entries
                   WHERE root_id = ?1 AND is_dir = 0 AND size >= ?2
                   GROUP BY size HAVING COUNT(*) > 1) shared ON shared.size = e.size
             WHERE e.root_id = ?1 AND e.is_dir = 0
             ORDER BY e.parent_id, e.name",
        )?;
        let rows = statement
            .query_map(rusqlite::params![root_id, min_size], |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut resolver = PathResolver::new(self.connection())?;
        let mut candidates = Vec::with_capacity(rows.len());
        for (index, (parent, name, size, modified)) in rows.into_iter().enumerate() {
            if index % 4096 == 0 {
                cancel.check()?;
            }
            let Some(parent) = parent else { continue };
            candidates.push(Candidate {
                path: lease.absolute(&resolver.directory(parent)?.join(name)),
                size: crate::index::from_sql_integer(size)?,
                modified,
            });
        }
        Ok(candidates)
    }
}

fn report(
    progress: &dyn ProgressSink<DuplicateProgress>,
    stage: DuplicateStage,
    done: u64,
    total: u64,
    bytes: u64,
) {
    progress.report(DuplicateProgress {
        stage,
        files_done: done,
        files_total: total,
        bytes_read: bytes,
    });
}

/// Orders candidate indexes by path: neighbours on disk are read together.
fn by_path(candidates: &[Candidate], mut indexes: Vec<usize>) -> Vec<usize> {
    indexes.sort_by(|&a, &b| candidates[a].path.cmp(&candidates[b].path));
    indexes
}

/// Runs `work` for every job on `threads` workers; the calling thread reports
/// progress. Results are returned in job order.
fn run_parallel<T: Send>(
    jobs: &[usize],
    threads: usize,
    cancel: &CancelToken,
    progress: &dyn ProgressSink<DuplicateProgress>,
    stage: DuplicateStage,
    bytes_read: &AtomicU64,
    work: impl Fn(&usize, &mut [u8]) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let total = jobs.len() as u64;
    report(
        progress,
        stage,
        0,
        total,
        bytes_read.load(Ordering::Relaxed),
    );
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let cursor = AtomicUsize::new(0);
    let done = AtomicU64::new(0);

    let collected: Result<Vec<(usize, T)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads.min(jobs.len()))
            .map(|_| {
                scope.spawn(|| -> Result<Vec<(usize, T)>> {
                    let mut buffer = vec![0_u8; CHUNK];
                    let mut local = Vec::new();
                    loop {
                        cancel.check()?;
                        let position = cursor.fetch_add(1, Ordering::Relaxed);
                        let Some(job) = jobs.get(position) else { break };
                        local.push((position, work(job, &mut buffer)?));
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(local)
                })
            })
            .collect();

        while !handles.iter().all(|handle| handle.is_finished()) {
            std::thread::sleep(POLL);
            report(
                progress,
                stage,
                done.load(Ordering::Relaxed),
                total,
                bytes_read.load(Ordering::Relaxed),
            );
        }
        let mut all = Vec::with_capacity(jobs.len());
        let mut first_error = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(local)) => all.extend(local),
                Ok(Err(error)) => first_error = first_error.or(Some(error)),
                Err(_) => {
                    first_error =
                        first_error.or(Some(Error::System("hashing thread panicked".into())));
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(all),
        }
    });
    let mut collected = collected?;
    report(
        progress,
        stage,
        total,
        total,
        bytes_read.load(Ordering::Relaxed),
    );
    collected.sort_by_key(|(position, _)| *position);
    Ok(collected.into_iter().map(|(_, outcome)| outcome).collect())
}

fn feed(
    file: &mut dyn Read,
    hasher: &mut blake3::Hasher,
    length: u64,
    buffer: &mut [u8],
    bytes_read: &AtomicU64,
    cancel: &CancelToken,
) -> io::Result<Feed> {
    let mut remaining = length;
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Ok(Feed::Cancelled);
        }
        let wanted = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let read = file.read(&mut buffer[..wanted])?;
        if read == 0 {
            return Ok(Feed::Short);
        }
        hasher.update(&buffer[..read]);
        bytes_read.fetch_add(read as u64, Ordering::Relaxed);
        remaining -= read as u64;
    }
    Ok(Feed::Done)
}

/// Opens the file and checks that it still has the indexed size.
fn open_checked(
    fs: &dyn Fs,
    candidate: &Candidate,
) -> std::result::Result<Box<dyn FsFile>, Outcome> {
    let file = fs
        .open(&candidate.path)
        .map_err(|error| Outcome::Unreadable(error.to_string()))?;
    match file.metadata() {
        Ok(metadata) if metadata.len == candidate.size => Ok(file),
        Ok(_) => Err(Outcome::Changed),
        Err(error) => Err(Outcome::Unreadable(error.to_string())),
    }
}

fn finish(result: io::Result<Feed>, hasher: &blake3::Hasher, complete: bool) -> Result<Outcome> {
    match result {
        Ok(Feed::Done) => Ok(Outcome::Hashed {
            hash: *hasher.finalize().as_bytes(),
            complete,
        }),
        Ok(Feed::Short) => Ok(Outcome::Changed),
        Ok(Feed::Cancelled) => Err(Error::Cancelled),
        Err(error) => Ok(Outcome::Unreadable(error.to_string())),
    }
}

fn quick_hash(
    fs: &dyn Fs,
    candidate: &Candidate,
    buffer: &mut [u8],
    bytes_read: &AtomicU64,
    cancel: &CancelToken,
) -> Result<Outcome> {
    let mut file = match open_checked(fs, candidate) {
        Ok(file) => file,
        Err(outcome) => return Ok(outcome),
    };
    let size = candidate.size;
    let complete = size <= 2 * SAMPLE;
    let mut hasher = blake3::Hasher::new();

    let result = if complete {
        feed(&mut file, &mut hasher, size, buffer, bytes_read, cancel)
    } else {
        (|| {
            match feed(&mut file, &mut hasher, SAMPLE, buffer, bytes_read, cancel)? {
                Feed::Done => {}
                other => return Ok(other),
            }
            file.seek(SeekFrom::Start(size - SAMPLE))?;
            feed(&mut file, &mut hasher, SAMPLE, buffer, bytes_read, cancel)
        })()
    };
    finish(result, &hasher, complete)
}

fn full_hash(
    fs: &dyn Fs,
    candidate: &Candidate,
    buffer: &mut [u8],
    bytes_read: &AtomicU64,
    cancel: &CancelToken,
) -> Result<Outcome> {
    let mut file = match open_checked(fs, candidate) {
        Ok(file) => file,
        Err(outcome) => return Ok(outcome),
    };
    let mut hasher = blake3::Hasher::new();
    let result = feed(
        &mut file,
        &mut hasher,
        candidate.size,
        buffer,
        bytes_read,
        cancel,
    );
    finish(result, &hasher, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease_guard::UncheckedLease;
    use crate::progress::NoProgress;
    use crate::scan::ScanOptions;
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "elora-dup-{label}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, content: &[u8]) {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scanned(tree: &TempTree) -> (Index, i64, VolumeLease) {
        let mut index = Index::open_in_memory().unwrap();
        let lease = crate::testutil::test_lease(&index, &tree.0);
        let summary = index
            .scan(
                &lease,
                Path::new(""),
                &ScanOptions::default(),
                &NoProgress,
                &CancelToken::new(),
                &UncheckedLease,
            )
            .unwrap();
        (index, summary.root_id, lease)
    }

    fn options(min_size: u64) -> DuplicateOptions {
        DuplicateOptions {
            min_size,
            threads: 0,
        }
    }

    fn find(index: &Index, lease: &VolumeLease, root: i64, min_size: u64) -> DuplicateReport {
        index
            .find_duplicates(
                lease,
                root,
                &options(min_size),
                &NoProgress,
                &CancelToken::new(),
            )
            .unwrap()
    }

    fn names(group: &DuplicateGroup, base: &Path) -> Vec<String> {
        group
            .files
            .iter()
            .map(|file| {
                file.path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    }

    fn content(byte: u8, length: usize) -> Vec<u8> {
        vec![byte; length]
    }

    #[test]
    fn finds_duplicates_among_small_and_large_files() {
        let tree = TempTree::new("basic");
        // small (fully hashed by the quick stage)
        tree.write("a/small1.txt", &content(1, 1000));
        tree.write("b/small2.txt", &content(1, 1000));
        tree.write("c/small_other.txt", &content(2, 1000)); // same size, different data
        // large: identical first/last 4 KiB but different middle
        let mut large_a = content(7, 40_000);
        let mut large_b = content(7, 40_000);
        large_a[20_000] = 1;
        large_b[20_000] = 2;
        tree.write("a/large_a.bin", &large_a);
        tree.write("b/large_b.bin", &large_b);
        // large true duplicates (three copies)
        let big = content(9, 100_000);
        tree.write("a/big.bin", &big);
        tree.write("b/big_copy.bin", &big);
        tree.write("c/big_copy2.bin", &big);
        // unique size
        tree.write("a/unique.dat", &content(5, 777));

        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);

        assert_eq!(report.groups.len(), 2, "{:?}", report.groups);
        // largest reclaimable first: 3 x 100000 -> 200000, then 2 x 1000 -> 1000
        assert_eq!(report.groups[0].size, 100_000);
        assert_eq!(
            names(&report.groups[0], &tree.0),
            ["a/big.bin", "b/big_copy.bin", "c/big_copy2.bin"]
        );
        assert_eq!(report.groups[0].reclaimable_bytes(), 200_000);
        assert_eq!(
            names(&report.groups[1], &tree.0),
            ["a/small1.txt", "b/small2.txt"]
        );
        assert_eq!(report.reclaimable_bytes(), 201_000);
        assert_eq!(report.groups[0].hash.len(), 64);
        assert_eq!(report.stats.candidates, 9 - 1); // everything except unique.dat
        assert_eq!(report.stats.unreadable + report.stats.changed, 0);
    }

    #[test]
    fn the_full_hash_separates_files_with_equal_first_and_last_blocks() {
        let tree = TempTree::new("middle");
        let mut a = content(3, 50_000);
        let mut b = content(3, 50_000);
        a[25_000] = 10;
        b[25_000] = 11;
        tree.write("a.bin", &a);
        tree.write("b.bin", &b);
        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);
        assert!(report.groups.is_empty());
        assert_eq!(
            report.stats.full_hashed, 2,
            "the quick hash cannot tell them apart"
        );
    }

    #[test]
    fn min_size_and_empty_files_are_respected() {
        let tree = TempTree::new("minsize");
        tree.write("e1", b"");
        tree.write("e2", b"");
        tree.write("s1", &content(1, 100));
        tree.write("s2", &content(1, 100));
        tree.write("l1", &content(1, 5000));
        tree.write("l2", &content(1, 5000));
        let (index, root, lease) = scanned(&tree);

        let everything = find(&index, &lease, root, 0);
        assert_eq!(everything.groups.len(), 2, "empty files are never a group");
        let only_large = find(&index, &lease, root, 1000);
        assert_eq!(only_large.groups.len(), 1);
        assert_eq!(only_large.groups[0].size, 5000);
        assert_eq!(find(&index, &lease, root, 1_000_000).groups.len(), 0);
    }

    #[test]
    fn stale_and_missing_files_are_counted_not_grouped() {
        let tree = TempTree::new("stale");
        tree.write("one.bin", &content(4, 20_000));
        tree.write("two.bin", &content(4, 20_000));
        tree.write("three.bin", &content(4, 20_000));
        tree.write("four.bin", &content(8, 20_000));
        let (index, root, lease) = scanned(&tree);

        tree.write("one.bin", &content(4, 21_000)); // size changed after the scan
        std::fs::remove_file(tree.path("two.bin")).unwrap(); // deleted after the scan
        let report = find(&index, &lease, root, 1);

        assert_eq!(report.stats.changed, 1);
        assert_eq!(report.stats.unreadable, 1);
        assert!(report.groups.is_empty(), "three.bin and four.bin differ");
    }

    #[test]
    fn serial_and_parallel_runs_give_identical_reports() {
        let tree = TempTree::new("threads");
        for group in 0..12_u8 {
            let data = content(group + 1, 9_000 + usize::from(group) * 10);
            for copy in 0..(2 + group % 3) {
                tree.write(&format!("g{group}/copy{copy}.bin"), &data);
            }
        }
        let (index, root, lease) = scanned(&tree);
        let run = |threads| {
            index
                .find_duplicates(
                    &lease,
                    root,
                    &DuplicateOptions {
                        min_size: 1,
                        threads,
                    },
                    &NoProgress,
                    &CancelToken::new(),
                )
                .unwrap()
        };
        let serial = run(1);
        let parallel = run(8);
        assert_eq!(serial.groups, parallel.groups);
        assert_eq!(serial.groups.len(), 12);
    }

    #[test]
    fn cancellation_stops_the_search() {
        let tree = TempTree::new("cancel");
        for number in 0..40 {
            tree.write(&format!("f{number}.bin"), &content(6, 30_000));
        }
        let (index, root, lease) = scanned(&tree);
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = index.find_duplicates(&lease, root, &options(1), &NoProgress, &cancel);
        assert!(matches!(result, Err(Error::Cancelled)));
    }

    #[test]
    fn progress_ends_each_stage_with_its_totals() {
        let tree = TempTree::new("progress");
        let data = content(2, 30_000);
        tree.write("x.bin", &data);
        tree.write("y.bin", &data);
        let (index, root, lease) = scanned(&tree);
        let events = Mutex::new(Vec::new());
        let sink = |event: DuplicateProgress| events.lock().unwrap().push(event);
        let report = index
            .find_duplicates(&lease, root, &options(1), &sink, &CancelToken::new())
            .unwrap();
        assert_eq!(report.groups.len(), 1);

        let events = events.lock().unwrap();
        assert_eq!(events.first().unwrap().stage, DuplicateStage::Collecting);
        let last_quick = events
            .iter()
            .rev()
            .find(|e| e.stage == DuplicateStage::QuickHash)
            .unwrap();
        assert_eq!((last_quick.files_done, last_quick.files_total), (2, 2));
        let last_full = events
            .iter()
            .rev()
            .find(|e| e.stage == DuplicateStage::FullHash)
            .unwrap();
        assert_eq!((last_full.files_done, last_full.files_total), (2, 2));
        assert_eq!(report.stats.bytes_read, 2 * (2 * SAMPLE) + 2 * 30_000);
    }

    #[test]
    fn modification_times_from_the_index_are_reported() {
        let tree = TempTree::new("mtime");
        let data = content(1, 10_000);
        tree.write("old.bin", &data);
        tree.write("new.bin", &data);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(tree.path("old.bin"))
            .unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        drop(file);
        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);
        let old = report.groups[0]
            .files
            .iter()
            .find(|f| f.path.ends_with("old.bin"))
            .unwrap();
        let new = report.groups[0]
            .files
            .iter()
            .find(|f| f.path.ends_with("new.bin"))
            .unwrap();
        assert_eq!(old.modified, Some(1_000_000_000));
        assert!(new.modified.unwrap() > old.modified.unwrap());
    }

    #[test]
    fn hard_links_are_merged_and_not_counted_as_reclaimable() {
        let tree = TempTree::new("links");
        let data = content(5, 50_000);
        tree.write("a/orig.bin", &data);
        std::fs::create_dir_all(tree.path("b")).unwrap();
        std::fs::create_dir_all(tree.path("c")).unwrap();
        std::fs::hard_link(tree.path("a/orig.bin"), tree.path("b/link1.bin")).unwrap();
        std::fs::hard_link(tree.path("a/orig.bin"), tree.path("c/link2.bin")).unwrap();
        tree.write("d/copy.bin", &data); // a real, independent duplicate

        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);

        assert_eq!(report.groups.len(), 1);
        let group = &report.groups[0];
        assert_eq!(
            group.files.len(),
            2,
            "two physical copies: the linked file and the copy"
        );
        assert_eq!(group.reclaimable_bytes(), 50_000, "not 100_000 or 150_000");
        let linked = group
            .files
            .iter()
            .find(|f| f.path.ends_with("a/orig.bin"))
            .unwrap();
        assert_eq!(linked.also_linked.len(), 2);
        assert!(
            linked
                .also_linked
                .iter()
                .any(|p| p.ends_with("b/link1.bin"))
        );
        assert!(
            linked
                .also_linked
                .iter()
                .any(|p| p.ends_with("c/link2.bin"))
        );
        let single = group
            .files
            .iter()
            .find(|f| f.path.ends_with("d/copy.bin"))
            .unwrap();
        assert!(single.also_linked.is_empty());

        assert_eq!(report.stats.candidates, 4);
        assert_eq!(report.stats.hard_link_aliases, 2);
        // only one representative per physical file is read in full
        assert_eq!(report.stats.full_hashed, 2);
        assert_eq!(report.stats.bytes_read, 4 * (2 * SAMPLE) + 2 * 50_000);
    }

    #[test]
    fn a_set_of_only_hard_links_is_not_a_duplicate_group() {
        let tree = TempTree::new("only-links");
        tree.write("one.bin", &content(1, 30_000));
        std::fs::hard_link(tree.path("one.bin"), tree.path("two.bin")).unwrap();
        std::fs::hard_link(tree.path("one.bin"), tree.path("three.bin")).unwrap();
        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);
        assert!(report.groups.is_empty());
        assert_eq!(report.stats.hard_link_only_sets, 1);
        assert_eq!(report.stats.hard_link_aliases, 2);
        assert_eq!(report.stats.full_hashed, 0, "nothing to confirm");
    }

    #[test]
    fn small_files_get_the_same_hard_link_treatment() {
        let tree = TempTree::new("small-links");
        tree.write("s1.txt", &content(2, 3000));
        std::fs::hard_link(tree.path("s1.txt"), tree.path("s1_link.txt")).unwrap();
        tree.write("s2.txt", &content(2, 3000));
        let (index, root, lease) = scanned(&tree);
        let report = find(&index, &lease, root, 1);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].files.len(), 2);
        assert_eq!(report.groups[0].reclaimable_bytes(), 3000);
        assert_eq!(
            report.stats.full_hashed, 0,
            "files up to 8 KiB are complete after the quick hash"
        );
    }

    #[test]
    fn skipped_files_are_listed_with_a_reason() {
        let tree = TempTree::new("skipped");
        tree.write("keep1.bin", &content(4, 20_000));
        tree.write("keep2.bin", &content(4, 20_000));
        tree.write("gone.bin", &content(4, 20_000));
        tree.write("grown.bin", &content(4, 20_000));
        let (index, root, lease) = scanned(&tree);
        std::fs::remove_file(tree.path("gone.bin")).unwrap();
        tree.write("grown.bin", &content(4, 25_000));

        let report = find(&index, &lease, root, 1);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.skipped.len(), 2);
        let gone = report
            .skipped
            .iter()
            .find(|(p, _)| p.ends_with("gone.bin"))
            .unwrap();
        assert!(!gone.1.is_empty());
        let grown = report
            .skipped
            .iter()
            .find(|(p, _)| p.ends_with("grown.bin"))
            .unwrap();
        assert!(grown.1.contains("size differs"));
    }
}
