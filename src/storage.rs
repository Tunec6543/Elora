use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use rusqlite::{Connection, params};

use crate::disks::DiskInfo;
use crate::files::FileCategory;

const CATEGORIES: [FileCategory; 7] = [
    FileCategory::Document,
    FileCategory::Image,
    FileCategory::Audio,
    FileCategory::Video,
    FileCategory::Archive,
    FileCategory::Code,
    FileCategory::Other,
];
const MAX_LARGEST_FILES: usize = 8;

#[derive(Clone, Debug)]
pub struct CategoryUsage {
    pub category: FileCategory,
    pub file_count: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct LargeFolder {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ExtensionUsage {
    pub extension: Option<String>,
    pub file_count: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct LargeFile {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct StorageAnalysis {
    pub completed_at: i64,
    pub file_count: u64,
    pub total_bytes: u64,
    pub skipped_directories: u64,
    pub categories: Vec<CategoryUsage>,
    pub extensions: Vec<ExtensionUsage>,
    pub largest_files: Vec<LargeFile>,
    pub large_folders: Vec<LargeFolder>,
}

#[derive(Clone, Debug)]
pub struct DriveSample {
    pub captured_at: i64,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct DriveHistory {
    pub mount_point: String,
    pub samples: Vec<DriveSample>,
}

#[derive(Clone, Debug)]
pub struct AnalysisSnapshot {
    pub completed_at: i64,
    pub categories: Vec<CategoryUsage>,
    pub folders: Vec<LargeFolder>,
}

#[derive(Clone, Debug, Default)]
pub struct PulseHistory {
    pub drives: Vec<DriveHistory>,
    pub analyses: Vec<AnalysisSnapshot>,
}

impl StorageAnalysis {
    fn empty() -> Self {
        Self {
            completed_at: Utc::now().timestamp(),
            file_count: 0,
            total_bytes: 0,
            skipped_directories: 0,
            categories: CATEGORIES
                .iter()
                .map(|&category| CategoryUsage {
                    category,
                    file_count: 0,
                    bytes: 0,
                })
                .collect(),
            extensions: Vec::new(),
            largest_files: Vec::new(),
            large_folders: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct StorageStore {
    path: PathBuf,
}

impl StorageStore {
    pub fn open_default() -> Result<Self, String> {
        let data_dir = dirs::data_dir().ok_or("Could not locate the application data directory")?;
        let directory = data_dir.join("Elora");
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        Self::open_at(directory.join("storage.db"))
    }

    fn open_at(path: PathBuf) -> Result<Self, String> {
        let store = Self { path };
        let connection = store.connection()?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS drive_snapshots (
                     id INTEGER PRIMARY KEY,
                     captured_at INTEGER NOT NULL,
                     mount_point TEXT NOT NULL,
                     total_bytes INTEGER NOT NULL,
                     available_bytes INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS drive_snapshots_mount_time
                     ON drive_snapshots (mount_point, captured_at);
                 CREATE INDEX IF NOT EXISTS drive_snapshots_captured_at
                     ON drive_snapshots (captured_at);
                 CREATE TABLE IF NOT EXISTS analysis_runs (
                     id INTEGER PRIMARY KEY,
                     completed_at INTEGER NOT NULL,
                     file_count INTEGER NOT NULL,
                     total_bytes INTEGER NOT NULL,
                     skipped_directories INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS analysis_runs_completed_at
                     ON analysis_runs (completed_at, id);
                 CREATE TABLE IF NOT EXISTS analysis_categories (
                     run_id INTEGER NOT NULL REFERENCES analysis_runs(id) ON DELETE CASCADE,
                     category TEXT NOT NULL,
                     file_count INTEGER NOT NULL,
                     bytes INTEGER NOT NULL,
                     PRIMARY KEY (run_id, category)
                 );
                 CREATE TABLE IF NOT EXISTS analysis_folders (
                     run_id INTEGER NOT NULL REFERENCES analysis_runs(id) ON DELETE CASCADE,
                     path TEXT NOT NULL,
                     bytes INTEGER NOT NULL,
                     PRIMARY KEY (run_id, path)
                 );
                 CREATE TABLE IF NOT EXISTS analysis_extensions (
                     run_id INTEGER NOT NULL REFERENCES analysis_runs(id) ON DELETE CASCADE,
                     extension TEXT NOT NULL,
                     file_count INTEGER NOT NULL,
                     bytes INTEGER NOT NULL,
                     PRIMARY KEY (run_id, extension)
                 );
                 CREATE TABLE IF NOT EXISTS analysis_largest_files (
                     run_id INTEGER NOT NULL REFERENCES analysis_runs(id) ON DELETE CASCADE,
                     path TEXT NOT NULL,
                     bytes INTEGER NOT NULL,
                     PRIMARY KEY (run_id, path)
                 );",
            )
            .map_err(|error| error.to_string())?;
        Ok(store)
    }

    fn connection(&self) -> Result<Connection, String> {
        Connection::open(&self.path).map_err(|error| error.to_string())
    }

    pub fn record_drive_snapshots(&self, disks: &[DiskInfo]) -> Result<bool, String> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        let now = Utc::now().timestamp();
        let mut inserted = false;
        for disk in disks {
            let count = transaction
                .execute(
                    "INSERT INTO drive_snapshots
                    (captured_at, mount_point, total_bytes, available_bytes)
                 SELECT ?1, ?2, ?3, ?4
                 WHERE NOT EXISTS (
                     SELECT 1 FROM drive_snapshots
                     WHERE mount_point = ?2 AND captured_at > ?5
                 )",
                    params![
                        now,
                        disk.mount_point,
                        to_sql_integer(disk.total)?,
                        to_sql_integer(disk.available)?,
                        now - 900
                    ],
                )
                .map_err(|error| error.to_string())?;
            inserted |= count > 0;
        }
        transaction.commit().map_err(|error| error.to_string())?;
        Ok(inserted)
    }

    pub fn load_pulse_history(&self, since: i64) -> Result<PulseHistory, String> {
        let connection = self.connection()?;
        let mut drives = BTreeMap::<String, Vec<DriveSample>>::new();
        let mut drive_statement = connection
            .prepare(
                "SELECT mount_point, captured_at, total_bytes, available_bytes
                 FROM drive_snapshots WHERE captured_at >= ?1
                 ORDER BY mount_point, captured_at",
            )
            .map_err(|error| error.to_string())?;
        let drive_rows = drive_statement
            .query_map([since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in drive_rows {
            let (mount_point, captured_at, total, available) =
                row.map_err(|error| error.to_string())?;
            drives.entry(mount_point).or_default().push(DriveSample {
                captured_at,
                total_bytes: from_sql_integer(total)?,
                available_bytes: from_sql_integer(available)?,
            });
        }

        let mut analyses = BTreeMap::<i64, AnalysisSnapshot>::new();
        let mut category_statement = connection
            .prepare(
                "SELECT ar.id, ar.completed_at, ac.category, ac.file_count, ac.bytes
                 FROM analysis_runs ar
                 JOIN analysis_categories ac ON ac.run_id = ar.id
                 WHERE ar.completed_at >= ?1
                 ORDER BY ar.completed_at, ar.id, ac.category",
            )
            .map_err(|error| error.to_string())?;
        let category_rows = category_statement
            .query_map([since], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in category_rows {
            let (run_id, completed_at, key, file_count, bytes) =
                row.map_err(|error| error.to_string())?;
            let Some(category) = FileCategory::from_storage_key(&key) else {
                continue;
            };
            analyses
                .entry(run_id)
                .or_insert_with(|| AnalysisSnapshot {
                    completed_at,
                    categories: Vec::new(),
                    folders: Vec::new(),
                })
                .categories
                .push(CategoryUsage {
                    category,
                    file_count: from_sql_integer(file_count)?,
                    bytes: from_sql_integer(bytes)?,
                });
        }

        let mut folder_statement = connection
            .prepare(
                "SELECT ar.id, af.path, af.bytes
                 FROM analysis_runs ar
                 JOIN analysis_folders af ON af.run_id = ar.id
                 WHERE ar.completed_at >= ?1
                 ORDER BY ar.completed_at, ar.id, af.bytes DESC",
            )
            .map_err(|error| error.to_string())?;
        let folder_rows = folder_statement
            .query_map([since], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in folder_rows {
            let (run_id, path, bytes) = row.map_err(|error| error.to_string())?;
            if let Some(snapshot) = analyses.get_mut(&run_id) {
                snapshot.folders.push(LargeFolder {
                    path: PathBuf::from(path),
                    bytes: from_sql_integer(bytes)?,
                });
            }
        }

        let mut analyses: Vec<_> = analyses.into_values().collect();
        analyses.sort_by_key(|snapshot| snapshot.completed_at);
        Ok(PulseHistory {
            drives: drives
                .into_iter()
                .map(|(mount_point, samples)| DriveHistory {
                    mount_point,
                    samples,
                })
                .collect(),
            analyses,
        })
    }

    pub fn save_analysis(&self, analysis: &StorageAnalysis) -> Result<(), String> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "INSERT INTO analysis_runs
                    (completed_at, file_count, total_bytes, skipped_directories)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    analysis.completed_at,
                    to_sql_integer(analysis.file_count)?,
                    to_sql_integer(analysis.total_bytes)?,
                    to_sql_integer(analysis.skipped_directories)?
                ],
            )
            .map_err(|error| error.to_string())?;
        let run_id = transaction.last_insert_rowid();

        for item in &analysis.categories {
            transaction
                .execute(
                    "INSERT INTO analysis_categories (run_id, category, file_count, bytes)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        run_id,
                        item.category.storage_key(),
                        to_sql_integer(item.file_count)?,
                        to_sql_integer(item.bytes)?
                    ],
                )
                .map_err(|error| error.to_string())?;
        }
        for folder in &analysis.large_folders {
            transaction
                .execute(
                    "INSERT INTO analysis_folders (run_id, path, bytes) VALUES (?1, ?2, ?3)",
                    params![
                        run_id,
                        folder.path.to_string_lossy().into_owned(),
                        to_sql_integer(folder.bytes)?
                    ],
                )
                .map_err(|error| error.to_string())?;
        }
        for extension in &analysis.extensions {
            transaction
                .execute(
                    "INSERT INTO analysis_extensions (run_id, extension, file_count, bytes)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        run_id,
                        extension.extension.as_deref().unwrap_or_default(),
                        to_sql_integer(extension.file_count)?,
                        to_sql_integer(extension.bytes)?
                    ],
                )
                .map_err(|error| error.to_string())?;
        }
        for file in &analysis.largest_files {
            transaction
                .execute(
                    "INSERT INTO analysis_largest_files (run_id, path, bytes)
                     VALUES (?1, ?2, ?3)",
                    params![
                        run_id,
                        file.path.to_string_lossy().into_owned(),
                        to_sql_integer(file.bytes)?
                    ],
                )
                .map_err(|error| error.to_string())?;
        }
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn load_latest_analysis(&self) -> Result<Option<StorageAnalysis>, String> {
        let connection = self.connection()?;
        let mut statement = connection
            .prepare(
                "SELECT id, completed_at, file_count, total_bytes, skipped_directories
                 FROM analysis_runs ORDER BY completed_at DESC, id DESC LIMIT 1",
            )
            .map_err(|error| error.to_string())?;
        let mut rows = statement.query([]).map_err(|error| error.to_string())?;
        let Some(row) = rows.next().map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let run_id: i64 = row.get(0).map_err(|error| error.to_string())?;
        let mut analysis = StorageAnalysis {
            completed_at: row.get(1).map_err(|error| error.to_string())?,
            file_count: from_sql_integer(row.get(2).map_err(|error| error.to_string())?)?,
            total_bytes: from_sql_integer(row.get(3).map_err(|error| error.to_string())?)?,
            skipped_directories: from_sql_integer(row.get(4).map_err(|error| error.to_string())?)?,
            categories: Vec::new(),
            extensions: Vec::new(),
            largest_files: Vec::new(),
            large_folders: Vec::new(),
        };
        drop(rows);
        drop(statement);

        let mut categories = connection
            .prepare(
                "SELECT category, file_count, bytes FROM analysis_categories
                 WHERE run_id = ?1 ORDER BY category",
            )
            .map_err(|error| error.to_string())?;
        let category_rows = categories
            .query_map([run_id], |row| {
                let key: String = row.get(0)?;
                let count: i64 = row.get(1)?;
                let bytes: i64 = row.get(2)?;
                Ok((key, count, bytes))
            })
            .map_err(|error| error.to_string())?;
        for row in category_rows {
            let (key, count, bytes) = row.map_err(|error| error.to_string())?;
            if let Some(category) = FileCategory::from_storage_key(&key) {
                analysis.categories.push(CategoryUsage {
                    category,
                    file_count: from_sql_integer(count)?,
                    bytes: from_sql_integer(bytes)?,
                });
            }
        }
        drop(categories);

        let mut extensions = connection
            .prepare(
                "SELECT extension, file_count, bytes FROM analysis_extensions
                 WHERE run_id = ?1 ORDER BY bytes DESC, extension",
            )
            .map_err(|error| error.to_string())?;
        let extension_rows = extensions
            .query_map([run_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in extension_rows {
            let (extension, file_count, bytes) = row.map_err(|error| error.to_string())?;
            analysis.extensions.push(ExtensionUsage {
                extension: (!extension.is_empty()).then_some(extension),
                file_count: from_sql_integer(file_count)?,
                bytes: from_sql_integer(bytes)?,
            });
        }
        drop(extensions);

        let mut largest_files = connection
            .prepare(
                "SELECT path, bytes FROM analysis_largest_files
                 WHERE run_id = ?1 ORDER BY bytes DESC, path",
            )
            .map_err(|error| error.to_string())?;
        let file_rows = largest_files
            .query_map([run_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| error.to_string())?;
        for row in file_rows {
            let (path, bytes) = row.map_err(|error| error.to_string())?;
            analysis.largest_files.push(LargeFile {
                path: PathBuf::from(path),
                bytes: from_sql_integer(bytes)?,
            });
        }
        drop(largest_files);

        let mut folders = connection
            .prepare(
                "SELECT path, bytes FROM analysis_folders
                 WHERE run_id = ?1 ORDER BY bytes DESC",
            )
            .map_err(|error| error.to_string())?;
        let folder_rows = folders
            .query_map([run_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| error.to_string())?;
        for row in folder_rows {
            let (path, bytes) = row.map_err(|error| error.to_string())?;
            analysis.large_folders.push(LargeFolder {
                path: PathBuf::from(path),
                bytes: from_sql_integer(bytes)?,
            });
        }
        Ok(Some(analysis))
    }
}

fn to_sql_integer(value: u64) -> Result<i64, String> {
    i64::try_from(value).map_err(|_| "Storage value exceeds SQLite integer capacity".to_string())
}

fn from_sql_integer(value: i64) -> Result<u64, String> {
    u64::try_from(value).map_err(|_| "Storage database contains a negative size".to_string())
}

pub fn analyze_roots(roots: &[PathBuf]) -> StorageAnalysis {
    let mut analysis = StorageAnalysis::empty();
    let mut category_totals = CATEGORIES
        .iter()
        .map(|&category| (category, (0_u64, 0_u64)))
        .collect::<BTreeMap<_, _>>();
    let mut extension_totals = BTreeMap::<Option<String>, (u64, u64)>::new();
    let mut folder_totals = BTreeMap::<PathBuf, u64>::new();

    for root in roots {
        let mut pending = vec![(root.clone(), None::<PathBuf>)];
        while let Some((directory, top_folder)) = pending.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => {
                    analysis.skipped_directories += 1;
                    continue;
                }
            };

            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        analysis.skipped_directories += 1;
                        continue;
                    }
                };
                let path = entry.path();
                let metadata = match std::fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(_) => {
                        analysis.skipped_directories += 1;
                        continue;
                    }
                };
                if metadata.file_type().is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    let top_folder = top_folder.clone().or_else(|| Some(path.clone()));
                    pending.push((path, top_folder));
                    continue;
                }
                if !metadata.is_file() {
                    continue;
                }

                let bytes = metadata.len();
                analysis.file_count += 1;
                analysis.total_bytes = analysis.total_bytes.saturating_add(bytes);
                let category = FileCategory::from_path(&path);
                if let Some((count, total)) = category_totals.get_mut(&category) {
                    *count += 1;
                    *total = total.saturating_add(bytes);
                }
                let extension = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_lowercase);
                let (count, total) = extension_totals.entry(extension).or_default();
                *count += 1;
                *total = total.saturating_add(bytes);
                track_largest_file(
                    &mut analysis.largest_files,
                    LargeFile {
                        path: path.clone(),
                        bytes,
                    },
                );
                if let Some(folder) = &top_folder {
                    let total = folder_totals.entry(folder.clone()).or_default();
                    *total = total.saturating_add(bytes);
                }
            }
        }
    }

    analysis.categories = CATEGORIES
        .iter()
        .map(|&category| {
            let (file_count, bytes) = category_totals[&category];
            CategoryUsage {
                category,
                file_count,
                bytes,
            }
        })
        .collect();
    analysis.extensions = extension_totals
        .into_iter()
        .map(|(extension, (file_count, bytes))| ExtensionUsage {
            extension,
            file_count,
            bytes,
        })
        .collect();
    analysis.extensions.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| left.extension.cmp(&right.extension))
    });
    analysis.large_folders = folder_totals
        .into_iter()
        .map(|(path, bytes)| LargeFolder { path, bytes })
        .collect();
    analysis
        .large_folders
        .sort_by_key(|folder| std::cmp::Reverse(folder.bytes));
    analysis.large_folders.truncate(8);
    analysis
}

fn track_largest_file(files: &mut Vec<LargeFile>, candidate: LargeFile) {
    files.push(candidate);
    files.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| left.path.cmp(&right.path))
    });
    files.truncate(MAX_LARGEST_FILES);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_file_categories_and_top_level_folder_sizes() {
        let root = std::env::temp_dir().join(format!(
            "elora-storage-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let folder = root.join("projects");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("app.rs"), [0_u8; 10]).unwrap();
        std::fs::write(folder.join("notes.txt"), [0_u8; 5]).unwrap();
        std::fs::write(folder.join("summary.TXT"), [0_u8; 2]).unwrap();
        std::fs::write(root.join("photo.png"), [0_u8; 20]).unwrap();

        let analysis = analyze_roots(std::slice::from_ref(&root));
        let code = analysis
            .categories
            .iter()
            .find(|usage| usage.category == FileCategory::Code)
            .unwrap();
        let images = analysis
            .categories
            .iter()
            .find(|usage| usage.category == FileCategory::Image)
            .unwrap();

        assert_eq!(analysis.file_count, 4);
        assert_eq!(analysis.total_bytes, 37);
        assert_eq!(code.bytes, 10);
        assert_eq!(images.bytes, 20);
        assert_eq!(analysis.large_folders[0].path, folder);
        assert_eq!(analysis.large_folders[0].bytes, 17);
        let text = analysis
            .extensions
            .iter()
            .find(|usage| usage.extension.as_deref() == Some("txt"))
            .unwrap();
        assert_eq!(text.file_count, 2);
        assert_eq!(text.bytes, 7);
        assert_eq!(
            analysis
                .extensions
                .iter()
                .find(|usage| usage.extension.as_deref() == Some("png"))
                .unwrap()
                .bytes,
            20
        );
        assert_eq!(analysis.largest_files[0].path, root.join("photo.png"));
        assert_eq!(analysis.largest_files[0].bytes, 20);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn persists_and_restores_the_latest_analysis() {
        let root = std::env::temp_dir().join(format!(
            "elora-storage-db-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = StorageStore::open_at(root.join("storage.db")).unwrap();
        let analysis = StorageAnalysis {
            completed_at: Utc::now().timestamp(),
            file_count: 2,
            total_bytes: 42,
            skipped_directories: 1,
            categories: vec![CategoryUsage {
                category: FileCategory::Document,
                file_count: 2,
                bytes: 42,
            }],
            extensions: vec![
                ExtensionUsage {
                    extension: Some("txt".to_string()),
                    file_count: 1,
                    bytes: 40,
                },
                ExtensionUsage {
                    extension: None,
                    file_count: 1,
                    bytes: 2,
                },
            ],
            largest_files: vec![LargeFile {
                path: PathBuf::from("C:\\Data\\notes.txt"),
                bytes: 40,
            }],
            large_folders: vec![LargeFolder {
                path: PathBuf::from("C:\\Data"),
                bytes: 42,
            }],
        };

        store.save_analysis(&analysis).unwrap();
        let restored = store.load_latest_analysis().unwrap().unwrap();
        assert_eq!(restored.file_count, analysis.file_count);
        assert_eq!(restored.total_bytes, analysis.total_bytes);
        assert_eq!(restored.skipped_directories, analysis.skipped_directories);
        assert_eq!(restored.categories[0].bytes, 42);
        assert_eq!(restored.extensions.len(), 2);
        assert_eq!(restored.extensions[0].extension.as_deref(), Some("txt"));
        assert_eq!(restored.extensions[1].extension, None);
        assert_eq!(restored.largest_files[0].bytes, 40);
        assert_eq!(restored.large_folders[0].bytes, 42);

        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn samples_drive_capacity_and_loads_category_and_folder_history() {
        let root = std::env::temp_dir().join(format!(
            "elora-pulse-db-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = StorageStore::open_at(root.join("storage.db")).unwrap();
        let disk = |available| DiskInfo {
            title: "Test".to_string(),
            mount_point: "T:\\".to_string(),
            device_name: "test".to_string(),
            kind: "Test".to_string(),
            file_system: "test".to_string(),
            total: 100,
            available,
            removable: false,
        };

        assert!(store.record_drive_snapshots(&[disk(60)]).unwrap());
        assert!(!store.record_drive_snapshots(&[disk(50)]).unwrap());
        let old_sample = Utc::now().timestamp() - 901;
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE drive_snapshots SET captured_at = ?1 WHERE mount_point = ?2",
                params![old_sample, "T:\\"],
            )
            .unwrap();
        assert!(store.record_drive_snapshots(&[disk(50)]).unwrap());

        let now = Utc::now().timestamp();
        for (completed_at, bytes) in [(now - 60, 10), (now, 20)] {
            store
                .save_analysis(&StorageAnalysis {
                    completed_at,
                    file_count: 1,
                    total_bytes: bytes,
                    skipped_directories: 0,
                    categories: vec![CategoryUsage {
                        category: FileCategory::Document,
                        file_count: 1,
                        bytes,
                    }],
                    extensions: Vec::new(),
                    largest_files: Vec::new(),
                    large_folders: vec![LargeFolder {
                        path: PathBuf::from("T:\\Projects"),
                        bytes,
                    }],
                })
                .unwrap();
        }

        let history = store.load_pulse_history(now - 30 * 24 * 60 * 60).unwrap();
        assert_eq!(history.drives.len(), 1);
        assert_eq!(history.drives[0].samples.len(), 2);
        assert!(
            history.drives[0].samples[1].available_bytes
                < history.drives[0].samples[0].available_bytes
        );
        assert_eq!(history.analyses.len(), 2);
        assert_eq!(history.analyses[0].categories[0].bytes, 10);
        assert_eq!(history.analyses[1].categories[0].bytes, 20);
        assert_eq!(history.analyses[1].folders[0].bytes, 20);

        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
