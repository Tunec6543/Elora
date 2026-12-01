use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use sysinfo::Disks;

pub struct DiskInfo {
    pub title: String,
    pub mount_point: String,
    pub device_name: String,
    pub kind: String,
    pub file_system: String,
    pub total: u64,
    pub available: u64,
    pub removable: bool,
}

#[derive(Clone, Debug)]
pub struct FileStatistics {
    pub total_files: u64,
    pub by_type: Vec<(String, u64)>,
    pub skipped_entries: u64,
}

#[derive(Clone, Debug)]
pub enum FileStatisticsState {
    Scanning { files_seen: u64 },
    Ready(FileStatistics),
    Failed(String),
}

enum ScanEvent {
    Progress {
        mount_point: String,
        files_seen: u64,
    },
    Finished {
        mount_point: String,
        result: Result<FileStatistics, String>,
    },
}

pub struct DiskStatisticsScanner {
    states: HashMap<String, FileStatisticsState>,
    jobs: Sender<PathBuf>,
    events: Receiver<ScanEvent>,
}

impl DiskStatisticsScanner {
    pub fn new() -> Self {
        let (jobs_sender, jobs_receiver) = mpsc::channel::<PathBuf>();
        let (events_sender, events_receiver) = mpsc::channel();

        std::thread::spawn(move || {
            while let Ok(root) = jobs_receiver.recv() {
                let mount_point = root.to_string_lossy().into_owned();
                let progress_sender = events_sender.clone();
                let result = scan_file_statistics(&root, |files_seen| {
                    if files_seen % 2_048 == 0 {
                        let _ = progress_sender.send(ScanEvent::Progress {
                            mount_point: mount_point.clone(),
                            files_seen,
                        });
                    }
                });
                let _ = events_sender.send(ScanEvent::Finished {
                    mount_point,
                    result,
                });
            }
        });

        Self {
            states: HashMap::new(),
            jobs: jobs_sender,
            events: events_receiver,
        }
    }

    pub fn sync_disks(&mut self, disks: &[DiskInfo], rescan: bool) {
        let mounted: HashSet<&str> = disks.iter().map(|disk| disk.mount_point.as_str()).collect();
        self.states
            .retain(|mount_point, _| mounted.contains(mount_point.as_str()));

        for disk in disks {
            let should_scan = match self.states.get(&disk.mount_point) {
                None => true,
                Some(FileStatisticsState::Scanning { .. }) => false,
                Some(_) => rescan,
            };
            if !should_scan {
                continue;
            }

            self.states.insert(
                disk.mount_point.clone(),
                FileStatisticsState::Scanning { files_seen: 0 },
            );
            if let Err(error) = self.jobs.send(PathBuf::from(&disk.mount_point)) {
                self.states.insert(
                    disk.mount_point.clone(),
                    FileStatisticsState::Failed(format!("Could not start file scan: {error}")),
                );
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        loop {
            match self.events.try_recv() {
                Ok(ScanEvent::Progress {
                    mount_point,
                    files_seen,
                }) => {
                    if let Some(FileStatisticsState::Scanning {
                        files_seen: current,
                    }) = self.states.get_mut(&mount_point)
                    {
                        *current = files_seen;
                    }
                }
                Ok(ScanEvent::Finished {
                    mount_point,
                    result,
                }) => {
                    let state = match result {
                        Ok(statistics) => FileStatisticsState::Ready(statistics),
                        Err(error) => FileStatisticsState::Failed(error),
                    };
                    if self.states.contains_key(&mount_point) {
                        self.states.insert(mount_point, state);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    for state in self.states.values_mut() {
                        if matches!(state, FileStatisticsState::Scanning { .. }) {
                            *state = FileStatisticsState::Failed(
                                "File scan worker stopped unexpectedly".to_string(),
                            );
                        }
                    }
                    break;
                }
            }
        }

        self.states
            .values()
            .any(|state| matches!(state, FileStatisticsState::Scanning { .. }))
    }

    pub fn state(&self, mount_point: &str) -> Option<&FileStatisticsState> {
        self.states.get(mount_point)
    }
}

// Gets current information about mounted volumes from the operating system.
pub fn load_disks() -> Result<Vec<DiskInfo>, String> {
    let disks = Disks::new_with_refreshed_list().map_err(|error| error.to_string())?;

    let mut result = Vec::new();

    for disk in &disks {
        let mount_point = disk.mount_point().display().to_string();
        let drive_name = mount_point.trim_end_matches('\\').trim_end_matches('/');
        let kind = if disk.is_removable() {
            "Removable".to_string()
        } else {
            format!("{:?}", disk.kind())
        };

        result.push(DiskInfo {
            title: drive_name.to_string(),
            mount_point,
            device_name: disk.name().to_string_lossy().into_owned(),
            kind,
            file_system: disk.file_system().to_string_lossy().to_string(),
            total: disk.total_space(),
            available: disk.available_space(),
            removable: disk.is_removable(),
        });
    }

    Ok(result)
}

fn scan_file_statistics(
    root: &Path,
    mut report_progress: impl FnMut(u64),
) -> Result<FileStatistics, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut counts = BTreeMap::<String, u64>::new();
    let mut total_files = 0u64;
    let mut skipped_entries = 0u64;

    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if directory == root => {
                return Err(format!("Could not read {}: {error}", root.display()));
            }
            Err(_) => {
                skipped_entries = skipped_entries.saturating_add(1);
                continue;
            }
        };

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    skipped_entries = skipped_entries.saturating_add(1);
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    skipped_entries = skipped_entries.saturating_add(1);
                    continue;
                }
            };

            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                total_files = total_files.saturating_add(1);
                let extension = entry
                    .path()
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(|extension| {
                        if extension.is_empty() {
                            "(no extension)".to_string()
                        } else {
                            format!(".{}", extension.to_lowercase())
                        }
                    })
                    .unwrap_or_else(|| "(no extension)".to_string());
                let count = counts.entry(extension).or_default();
                *count = count.saturating_add(1);
                report_progress(total_files);
            }
        }
    }

    let mut by_type: Vec<(String, u64)> = counts.into_iter().collect();
    by_type.sort_by(|(left_type, left_count), (right_type, right_count)| {
        right_count
            .cmp(left_count)
            .then_with(|| left_type.cmp(right_type))
    });

    let other_count = by_type
        .iter()
        .skip(5)
        .fold(0u64, |total, (_, count)| total.saturating_add(*count));
    by_type.truncate(5);
    if other_count > 0 {
        by_type.push(("Other".to_string(), other_count));
    }

    Ok(FileStatistics {
        total_files,
        by_type,
        skipped_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn scans_nested_files_and_groups_extensions() {
        let root = std::env::temp_dir().join(format!(
            "elora-disk-scan-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("readme.TXT"), "text").unwrap();
        fs::write(root.join("no-extension"), "data").unwrap();
        fs::write(root.join("image.png"), "image").unwrap();
        fs::write(nested.join("table.csv"), "table").unwrap();

        let statistics = scan_file_statistics(&root, |_| {}).unwrap();

        assert_eq!(statistics.total_files, 4);
        assert_eq!(
            statistics.by_type,
            vec![
                ("(no extension)".to_string(), 1),
                (".csv".to_string(), 1),
                (".png".to_string(), 1),
                (".txt".to_string(), 1),
            ]
        );
        assert_eq!(statistics.skipped_entries, 0);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn limits_extension_breakdown_and_aggregates_the_rest() {
        let root = std::env::temp_dir().join(format!(
            "elora-disk-scan-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        for extension in ["a", "b", "c", "d", "e", "f", "g"] {
            fs::write(root.join(format!("file.{extension}")), "data").unwrap();
        }

        let statistics = scan_file_statistics(&root, |_| {}).unwrap();

        assert_eq!(statistics.total_files, 7);
        assert_eq!(statistics.by_type.len(), 6);
        assert_eq!(statistics.by_type.last(), Some(&("Other".to_string(), 2)));

        fs::remove_dir_all(root).unwrap();
    }
}
