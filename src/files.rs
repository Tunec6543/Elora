use std::path::{Path, PathBuf};
use std::time::SystemTime;

// Запись о файле или папке
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

// Чтение содержимого папки. Папки идут первыми, дальше сортировка по имени.
// Элементы, которые не удалось прочитать, пропускаются.
pub fn read_directory(path: &Path) -> Result<Vec<FileEntry>, String> {
    let read_dir = std::fs::read_dir(path).map_err(|error| error.to_string())?;

    let mut entries = Vec::new();

    for item in read_dir {
        let Ok(item) = item else { continue };
        let Ok(metadata) = item.metadata() else { continue };

        entries.push(FileEntry {
            name: item.file_name().to_string_lossy().into_owned(),
            path: item.path(),
            is_dir: metadata.is_dir(),
            size: if metadata.is_file() { metadata.len() } else { 0 },
            modified: metadata.modified().ok(),
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(entries)
}
