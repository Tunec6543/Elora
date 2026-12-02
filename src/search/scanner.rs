use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::filters::SearchFilter;
use super::results::{ScanReport, SearchResult};

pub const MAX_STORED_RESULTS: usize = 25_000;
const MAX_ERROR_PATHS: usize = 5;
const RESULT_BATCH_SIZE: usize = 64;
const RESULT_BATCH_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    pub visited_count: usize,
    pub matched_count: usize,
    pub current_drive: Option<PathBuf>,
}

pub fn scan(
    roots: &[PathBuf],
    filter: &SearchFilter,
    include_hidden: bool,
    cancelled: &AtomicBool,
    mut send_results: impl FnMut(Vec<SearchResult>),
    mut progress: impl FnMut(ScanProgress),
) -> ScanReport {
    let mut report = ScanReport::empty();
    let mut visited_since_update = 0usize;
    let mut stored_count = 0usize;
    let mut pending_results = Vec::with_capacity(RESULT_BATCH_SIZE);
    let mut last_batch_sent = Instant::now();

    for root in roots {
        if cancelled.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }

        match std::fs::symlink_metadata(root) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                record_inaccessible(&mut report, root);
                continue;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                record_disconnected(&mut report, root);
                continue;
            }
            Err(_) => {
                record_inaccessible(&mut report, root);
                continue;
            }
        }

        progress(ScanProgress {
            visited_count: report.visited_count,
            matched_count: report.matched_count,
            current_drive: Some(root.clone()),
        });
        let mut pending = vec![root.clone()];
        let mut drive_disconnected = false;
        while let Some(directory) = pending.pop() {
            if cancelled.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }

            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => {
                    if std::fs::symlink_metadata(root).is_err() {
                        record_disconnected(&mut report, root);
                        drive_disconnected = true;
                        break;
                    }
                    record_inaccessible(&mut report, &directory);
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
                        if std::fs::symlink_metadata(root).is_err() {
                            record_disconnected(&mut report, root);
                            drive_disconnected = true;
                            break;
                        }
                        record_access_error(&mut report);
                        continue;
                    }
                };
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let metadata = match std::fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(_) => {
                        if std::fs::symlink_metadata(root).is_err() {
                            record_disconnected(&mut report, root);
                            drive_disconnected = true;
                            break;
                        }
                        record_access_error(&mut report);
                        continue;
                    }
                };
                report.visited_count += 1;
                visited_since_update += 1;

                if visited_since_update >= 256 {
                    progress(ScanProgress {
                        visited_count: report.visited_count,
                        matched_count: report.matched_count,
                        current_drive: Some(root.clone()),
                    });
                    visited_since_update = 0;
                }

                if metadata.file_type().is_symlink() {
                    continue;
                }
                if !include_hidden && is_hidden(&name, &metadata) {
                    continue;
                }

                if metadata.is_dir() {
                    pending.push(path);
                    continue;
                }
                if !metadata.is_file()
                    || !filter.matches(&name, metadata.len(), metadata.modified().ok())
                {
                    continue;
                }

                report.matched_count += 1;
                if stored_count < MAX_STORED_RESULTS {
                    stored_count += 1;
                    pending_results.push(SearchResult {
                        extension: Path::new(&name)
                            .extension()
                            .and_then(|extension| extension.to_str())
                            .map(str::to_string),
                        name,
                        path,
                        size: metadata.len(),
                        modified: metadata.modified().ok(),
                        drive: root.clone(),
                    });
                    if pending_results.len() >= RESULT_BATCH_SIZE
                        || stored_count == 1
                        || last_batch_sent.elapsed() >= RESULT_BATCH_INTERVAL
                    {
                        send_results(std::mem::take(&mut pending_results));
                        pending_results = Vec::with_capacity(RESULT_BATCH_SIZE);
                        last_batch_sent = Instant::now();
                    }
                } else {
                    report.truncated = true;
                }
            }

            if report.cancelled || drive_disconnected {
                break;
            }
        }

        if report.cancelled {
            break;
        }
        if drive_disconnected {
            continue;
        }
    }

    if !pending_results.is_empty() {
        send_results(pending_results);
    }
    progress(ScanProgress {
        visited_count: report.visited_count,
        matched_count: report.matched_count,
        current_drive: None,
    });
    report
}

fn record_access_error(report: &mut ScanReport) {
    report.access_error_count += 1;
}

fn record_inaccessible(report: &mut ScanReport, path: &Path) {
    record_access_error(report);
    if report.inaccessible_paths.len() < MAX_ERROR_PATHS {
        report.inaccessible_paths.push(path.to_path_buf());
    }
}

fn record_disconnected(report: &mut ScanReport, path: &Path) {
    if report.disconnected_drives.len() < MAX_ERROR_PATHS {
        report.disconnected_drives.push(path.to_path_buf());
    }
}

fn is_hidden(name: &str, metadata: &std::fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        return metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0;
    }

    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "elora_search_{label}_{}_{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ))
    }

    static NEXT_TEMP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[test]
    fn scans_multiple_roots_and_skips_symbolic_links() {
        let first = temporary_directory("first");
        let second = temporary_directory("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(first.join("alpha.txt"), "a").unwrap();
        std::fs::write(second.join("beta.txt"), "b").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&second, first.join("external-link")).unwrap();

        let mut results = Vec::new();
        let report = scan(
            &[first.clone(), second.clone()],
            &SearchFilter::parse(
                ".txt",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |batch| results.extend(batch),
            |_| {},
        );
        assert_eq!(report.matched_count, 2);
        assert!(results.iter().any(|result| result.name == "alpha.txt"));
        assert!(results.iter().any(|result| result.name == "beta.txt"));
        assert!(!results.iter().any(|result| result.name == "external-link"));

        std::fs::remove_dir_all(first).unwrap();
        std::fs::remove_dir_all(second).unwrap();
    }

    #[test]
    fn sends_first_result_batch_while_scanning_is_still_active() {
        let directory = temporary_directory("stream");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("first.txt"), "").unwrap();
        std::fs::write(directory.join("second.txt"), "").unwrap();

        let (batch_sender, batch_receiver) = std::sync::mpsc::channel();
        let (resume_sender, resume_receiver) = std::sync::mpsc::channel();
        let worker_directory = directory.clone();
        let worker = std::thread::spawn(move || {
            scan(
                &[worker_directory],
                &SearchFilter::parse(
                    ".txt",
                    super::super::filters::SearchMode::Automatic,
                    "",
                    "",
                    "",
                    "",
                )
                .unwrap(),
                false,
                &AtomicBool::new(false),
                {
                    let mut first_batch = true;
                    move |batch| {
                        batch_sender.send(batch).unwrap();
                        if first_batch {
                            first_batch = false;
                            resume_receiver.recv().unwrap();
                        }
                    }
                },
                |_| {},
            )
        });

        let first_batch = batch_receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first_batch.len(), 1);
        assert!(!worker.is_finished());
        resume_sender.send(()).unwrap();

        let report = worker.join().unwrap();
        assert_eq!(report.matched_count, 2);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reports_a_drive_disconnected_after_the_scan_starts() {
        let directory = temporary_directory("disconnect");
        std::fs::create_dir_all(&directory).unwrap();
        let report = scan(
            std::slice::from_ref(&directory),
            &SearchFilter::parse(
                ".txt",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |_| {},
            |progress| {
                if progress.current_drive.is_some() {
                    std::fs::remove_dir_all(&directory).unwrap();
                }
            },
        );
        assert_eq!(report.disconnected_drives, vec![directory]);
    }

    #[test]
    fn reports_no_matches_for_a_valid_query() {
        let directory = temporary_directory("no_matches");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("available.txt"), "").unwrap();
        let report = scan(
            std::slice::from_ref(&directory),
            &SearchFilter::parse(
                "missing",
                super::super::filters::SearchMode::Name,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |_| {},
            |_| {},
        );
        assert_eq!(report.matched_count, 0);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reports_missing_roots_and_inaccessible_paths_without_panicking() {
        let missing = temporary_directory("missing");
        let report = scan(
            std::slice::from_ref(&missing),
            &SearchFilter::parse(
                "x",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |_| {},
            |_| {},
        );
        assert_eq!(report.disconnected_drives, vec![missing]);

        let file = temporary_directory("not_directory");
        std::fs::write(&file, "").unwrap();
        let report = scan(
            std::slice::from_ref(&file),
            &SearchFilter::parse(
                "x",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |_| {},
            |_| {},
        );
        assert_eq!(report.access_error_count, 1);
        assert_eq!(report.inaccessible_paths, vec![file.clone()]);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn honours_cancellation_and_caps_stored_results_while_counting_matches() {
        let directory = temporary_directory("many");
        std::fs::create_dir_all(&directory).unwrap();
        for index in 0..(MAX_STORED_RESULTS + 25) {
            std::fs::write(directory.join(format!("match-{index}.txt")), "").unwrap();
        }

        let mut results = Vec::new();
        let report = scan(
            std::slice::from_ref(&directory),
            &SearchFilter::parse(
                ".txt",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &AtomicBool::new(false),
            |batch| results.extend(batch),
            |_| {},
        );
        assert_eq!(report.matched_count, MAX_STORED_RESULTS + 25);
        assert_eq!(results.len(), MAX_STORED_RESULTS);
        assert!(report.truncated);

        let cancellation = AtomicBool::new(false);
        let mut results_before_cancel = Vec::new();
        let cancelled = scan(
            std::slice::from_ref(&directory),
            &SearchFilter::parse(
                ".txt",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            &cancellation,
            |batch| results_before_cancel.extend(batch),
            |progress| {
                if progress.visited_count > 0 {
                    cancellation.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(cancelled.cancelled);
        assert!(cancelled.visited_count < MAX_STORED_RESULTS + 25);
        assert!(!results_before_cancel.is_empty());

        std::fs::remove_dir_all(directory).unwrap();
    }
}
