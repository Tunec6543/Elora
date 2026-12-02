use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::thread::JoinHandle;

const WALK_PROGRESS_INTERVAL: u64 = 256;
const MAX_CANDIDATE_FILES: u64 = 250_000;
const BUFFER_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    pub size: u64,
    pub files: Vec<PathBuf>,
}

impl DuplicateGroup {
    pub fn reclaimable_bytes(&self) -> u64 {
        self.size
            .saturating_mul(self.files.len().saturating_sub(1) as u64)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub scanned_files: u64,
    pub candidate_files: u64,
    pub checked_candidate_files: u64,
    pub read_errors: u64,
    pub cancelled: bool,
    pub truncated: bool,
}

impl DuplicateReport {
    pub fn duplicate_file_count(&self) -> u64 {
        self.groups.iter().fold(0_u64, |total, group| {
            total.saturating_add(group.files.len() as u64)
        })
    }

    pub fn reclaimable_bytes(&self) -> u64 {
        self.groups.iter().fold(0_u64, |total, group| {
            total.saturating_add(group.reclaimable_bytes())
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DuplicateScanPhase {
    #[default]
    Counting,
    Comparing,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DuplicateProgress {
    pub phase: DuplicateScanPhase,
    pub visited_files: u64,
    pub candidate_files: u64,
    pub checked_candidate_files: u64,
}

pub enum DuplicateMessage {
    Progress(DuplicateProgress),
    Finished(DuplicateReport),
}

pub struct DuplicateTask {
    receiver: Receiver<DuplicateMessage>,
    cancellation: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl DuplicateTask {
    pub fn cancel(&self) {
        self.cancellation.store(true, Ordering::Relaxed);
    }

    pub fn try_recv(&self) -> Result<DuplicateMessage, TryRecvError> {
        self.receiver.try_recv()
    }

    pub fn join_if_finished(&mut self) -> Option<Result<(), String>> {
        let worker = self.worker.as_ref()?;
        if !worker.is_finished() {
            return None;
        }
        self.worker.take().map(|worker| {
            worker
                .join()
                .map_err(|_| "Duplicate scan worker panicked".to_string())
        })
    }
}

impl Drop for DuplicateTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn start(roots: Vec<PathBuf>, ctx: eframe::egui::Context) -> DuplicateTask {
    let (sender, receiver) = mpsc::sync_channel(8);
    let cancellation = Arc::new(AtomicBool::new(false));
    let worker_cancellation = Arc::clone(&cancellation);

    let worker = thread::spawn(move || {
        let report = scan(&roots, &worker_cancellation, |progress| {
            let _ = sender.try_send(DuplicateMessage::Progress(progress));
            ctx.request_repaint();
        });
        let _ = sender.send(DuplicateMessage::Finished(report));
        ctx.request_repaint();
    });

    DuplicateTask {
        receiver,
        cancellation,
        worker: Some(worker),
    }
}

pub fn scan(
    roots: &[PathBuf],
    cancelled: &AtomicBool,
    mut progress: impl FnMut(DuplicateProgress),
) -> DuplicateReport {
    let mut report = DuplicateReport::default();
    let mut size_counts = HashMap::<u64, u64>::new();
    let first_pass = walk_files(
        roots,
        cancelled,
        |_, size| {
            let count = size_counts.entry(size).or_default();
            *count = count.saturating_add(1);
            true
        },
        |visited_files| {
            progress(DuplicateProgress {
                phase: DuplicateScanPhase::Counting,
                visited_files,
                ..DuplicateProgress::default()
            });
        },
    );
    report.scanned_files = first_pass.visited_files;
    report.read_errors = first_pass.read_errors;
    if first_pass.cancelled || cancelled.load(Ordering::Relaxed) {
        report.cancelled = true;
        return report;
    }

    size_counts.retain(|_, count| *count > 1);
    report.candidate_files = size_counts
        .values()
        .fold(0_u64, |total, count| total.saturating_add(*count));

    if report.candidate_files == 0 {
        progress(DuplicateProgress {
            phase: DuplicateScanPhase::Comparing,
            visited_files: report.scanned_files,
            ..DuplicateProgress::default()
        });
        return report;
    }

    let mut content_classes = HashMap::<(u64, u64), Vec<ContentClass>>::new();
    let checked_candidate_files = Cell::new(0_u64);
    let candidate_file_count = report.candidate_files;
    let second_pass = walk_files(
        roots,
        cancelled,
        |path, size| {
            if !size_counts.contains_key(&size) {
                return true;
            }
            if checked_candidate_files.get() >= MAX_CANDIDATE_FILES {
                report.truncated = true;
                return false;
            }
            let checked = checked_candidate_files.get() + 1;
            checked_candidate_files.set(checked);
            report.checked_candidate_files = checked;

            let fingerprint = match fingerprint_file(&path, size, cancelled) {
                Ok(Some(fingerprint)) => fingerprint,
                Ok(None) => return false,
                Err(_) => {
                    report.read_errors = report.read_errors.saturating_add(1);
                    return true;
                }
            };
            let classes = content_classes.entry((size, fingerprint)).or_default();
            let mut matched = false;
            for class in classes.iter_mut() {
                match files_equal(&class.representative, &path, size, cancelled) {
                    Ok(Some(true)) => {
                        class.duplicates.push(path.clone());
                        matched = true;
                        break;
                    }
                    Ok(Some(false)) => {}
                    Ok(None) => return false,
                    Err(_) => {
                        report.read_errors = report.read_errors.saturating_add(1);
                        return true;
                    }
                }
            }
            if !matched {
                classes.push(ContentClass {
                    representative: path,
                    duplicates: Vec::new(),
                });
            }
            true
        },
        |visited_files| {
            progress(DuplicateProgress {
                phase: DuplicateScanPhase::Comparing,
                visited_files,
                candidate_files: candidate_file_count,
                checked_candidate_files: checked_candidate_files.get(),
            });
        },
    );
    report.checked_candidate_files = checked_candidate_files.get();
    report.read_errors = report.read_errors.saturating_add(second_pass.read_errors);
    report.cancelled = second_pass.cancelled || cancelled.load(Ordering::Relaxed);
    report.truncated |= second_pass.stopped_early && !report.cancelled;

    for ((size, _), classes) in content_classes {
        for class in classes {
            if class.duplicates.is_empty() {
                continue;
            }
            let mut files = Vec::with_capacity(class.duplicates.len() + 1);
            files.push(class.representative);
            files.extend(class.duplicates);
            report.groups.push(DuplicateGroup { size, files });
        }
    }
    report.groups.sort_by(|left, right| {
        right
            .reclaimable_bytes()
            .cmp(&left.reclaimable_bytes())
            .then_with(|| right.size.cmp(&left.size))
            .then_with(|| left.files[0].cmp(&right.files[0]))
    });
    progress(DuplicateProgress {
        phase: DuplicateScanPhase::Comparing,
        visited_files: second_pass.visited_files,
        candidate_files: candidate_file_count,
        checked_candidate_files: checked_candidate_files.get(),
    });
    report
}

#[derive(Default)]
struct WalkReport {
    visited_files: u64,
    read_errors: u64,
    cancelled: bool,
    stopped_early: bool,
}

struct ContentClass {
    representative: PathBuf,
    duplicates: Vec<PathBuf>,
}

fn walk_files(
    roots: &[PathBuf],
    cancelled: &AtomicBool,
    mut visit: impl FnMut(PathBuf, u64) -> bool,
    mut progress: impl FnMut(u64),
) -> WalkReport {
    let mut report = WalkReport::default();
    let mut pending = Vec::new();
    for root in roots {
        match std::fs::symlink_metadata(root) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                pending.push(root.clone())
            }
            Ok(_) | Err(_) => report.read_errors = report.read_errors.saturating_add(1),
        }
    }

    while let Some(directory) = pending.pop() {
        if cancelled.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                report.read_errors = report.read_errors.saturating_add(1);
                continue;
            }
        };
        for entry in entries {
            if cancelled.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    report.read_errors = report.read_errors.saturating_add(1);
                    continue;
                }
            };
            let path = entry.path();
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    report.read_errors = report.read_errors.saturating_add(1);
                    continue;
                }
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                pending.push(path);
                continue;
            }
            if !metadata.is_file() {
                continue;
            }

            report.visited_files = report.visited_files.saturating_add(1);
            if !visit(path, metadata.len()) {
                report.stopped_early = true;
                break;
            }
            if report.visited_files % WALK_PROGRESS_INTERVAL == 0 {
                progress(report.visited_files);
            }
        }
        if report.cancelled || report.stopped_early {
            break;
        }
    }

    if cancelled.load(Ordering::Relaxed) {
        report.cancelled = true;
    }
    progress(report.visited_files);
    report
}

fn fingerprint_file(
    path: &Path,
    expected_size: u64,
    cancelled: &AtomicBool,
) -> io::Result<Option<u64>> {
    let mut file = File::open(path)?;
    let mut hasher = DefaultHasher::new();
    let mut buffer = [0_u8; BUFFER_SIZE];
    let mut remaining = expected_size;
    while remaining > 0 {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let chunk_size = remaining.min(BUFFER_SIZE as u64) as usize;
        file.read_exact(&mut buffer[..chunk_size])?;
        hasher.write(&buffer[..chunk_size]);
        remaining -= chunk_size as u64;
    }
    let mut extra = [0_u8; 1];
    if file.read(&mut extra)? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File size changed during duplicate scan",
        ));
    }
    Ok(Some(hasher.finish()))
}

fn files_equal(
    first_path: &Path,
    second_path: &Path,
    expected_size: u64,
    cancelled: &AtomicBool,
) -> io::Result<Option<bool>> {
    let mut first = File::open(first_path)?;
    let mut second = File::open(second_path)?;
    let mut first_buffer = [0_u8; BUFFER_SIZE];
    let mut second_buffer = [0_u8; BUFFER_SIZE];
    let mut remaining = expected_size;
    while remaining > 0 {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let chunk_size = remaining.min(BUFFER_SIZE as u64) as usize;
        first.read_exact(&mut first_buffer[..chunk_size])?;
        second.read_exact(&mut second_buffer[..chunk_size])?;
        if first_buffer[..chunk_size] != second_buffer[..chunk_size] {
            return Ok(Some(false));
        }
        remaining -= chunk_size as u64;
    }
    let mut first_extra = [0_u8; 1];
    let mut second_extra = [0_u8; 1];
    let first_has_extra = first.read(&mut first_extra)? != 0;
    let second_has_extra = second.read(&mut second_extra)? != 0;
    Ok(Some(!first_has_extra && !second_has_extra))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory() -> PathBuf {
        std::env::temp_dir().join(format!(
            "elora_duplicates_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn groups_exact_matches_and_reports_reclaimable_bytes() {
        let root = temporary_directory();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("first.bin"), b"same content").unwrap();
        std::fs::write(root.join("copy.bin"), b"same content").unwrap();
        std::fs::write(root.join("different.bin"), b"diff content").unwrap();
        std::fs::write(root.join("unique.bin"), b"unique size").unwrap();

        let report = scan(&[root.clone()], &AtomicBool::new(false), |_| {});

        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].files.len(), 2);
        assert_eq!(report.groups[0].size, 12);
        assert_eq!(report.reclaimable_bytes(), 12);
        assert_eq!(report.duplicate_file_count(), 2);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_during_candidate_counting_returns_no_partial_groups() {
        let root = temporary_directory();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("first.bin"), b"same content").unwrap();
        std::fs::write(root.join("copy.bin"), b"same content").unwrap();
        let cancelled = AtomicBool::new(true);

        let report = scan(&[root.clone()], &cancelled, |_| {});

        assert!(report.cancelled);
        assert!(report.groups.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn groups_zero_byte_files_as_identical() {
        let root = temporary_directory();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("empty-one"), []).unwrap();
        std::fs::write(root.join("empty-two"), []).unwrap();

        let report = scan(&[root.clone()], &AtomicBool::new(false), |_| {});

        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].size, 0);
        assert_eq!(report.groups[0].files.len(), 2);
        assert_eq!(report.reclaimable_bytes(), 0);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn background_task_delivers_results_and_joins() {
        let root = temporary_directory();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("first.bin"), b"same content").unwrap();
        std::fs::write(root.join("copy.bin"), b"same content").unwrap();
        let mut task = start(vec![root.clone()], eframe::egui::Context::default());

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut report = None;
        while report.is_none() && Instant::now() < deadline {
            match task.try_recv() {
                Ok(DuplicateMessage::Finished(result)) => report = Some(result),
                Ok(DuplicateMessage::Progress(_)) | Err(TryRecvError::Empty) => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let report = report.expect("duplicate scan did not finish");
        assert_eq!(report.groups.len(), 1);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = task.join_if_finished() {
                assert!(result.is_ok());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "duplicate worker did not terminate"
            );
            thread::sleep(Duration::from_millis(1));
        }

        drop(task);
        std::fs::remove_dir_all(root).unwrap();
    }
}
