use std::cmp::Ordering;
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

// Колонка, по которой отсортирован список
#[derive(Clone, Copy, PartialEq)]
pub enum SortKey {
    Name,
    Modified,
    Size,
}

// Чтение содержимого папки. Элементы, которые не удалось прочитать, пропускаются.
// Сортировка выполняется отдельно (sort_entries).
pub fn read_directory(path: &Path, show_hidden: bool) -> Result<Vec<FileEntry>, String> {
    if !path.exists() {
        return Err(format!("Folder no longer exists: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("Not a folder: {}", path.display()));
    }

    let read_dir = std::fs::read_dir(path).map_err(|error| error.to_string())?;

    let mut entries = Vec::new();

    for item in read_dir {
        let Ok(item) = item else { continue };
        let Ok(metadata) = item.metadata() else {
            continue;
        };

        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_hidden(&name, &metadata) {
            continue;
        }

        entries.push(FileEntry {
            name,
            path: item.path(),
            is_dir: metadata.is_dir(),
            size: if metadata.is_file() {
                metadata.len()
            } else {
                0
            },
            modified: metadata.modified().ok(),
        });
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

    Ok(entries)
}

fn compare_names(a: &FileEntry, b: &FileEntry) -> Ordering {
    a.name.to_lowercase().cmp(&b.name.to_lowercase())
}

// Сортировка: папки всегда идут первыми, внутри групп — по выбранной колонке.
// Папки при сортировке по размеру упорядочиваются по имени.
pub fn sort_entries(entries: &mut [FileEntry], key: SortKey, ascending: bool) {
    entries.sort_by(|a, b| {
        let groups = b.is_dir.cmp(&a.is_dir);
        if groups != Ordering::Equal {
            return groups;
        }

        if key == SortKey::Size && a.is_dir {
            return compare_names(a, b);
        }

        let ordering = match key {
            SortKey::Name => compare_names(a, b),
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Size => a.size.cmp(&b.size),
        }
        // При равенстве значений порядок определяется именем.
        .then_with(|| compare_names(a, b));

        if ascending {
            ordering
        } else {
            ordering.reverse()
        }
    });
}

// Открытие файла программой по умолчанию. Выполняется в отдельном потоке,
// чтобы интерфейс не зависал, если система отвечает медленно.
pub fn open_with_default_app(path: PathBuf) {
    std::thread::spawn(move || {
        if let Err(error) = opener::open(&path) {
            eprintln!("Не удалось открыть {}: {error}", path.display());
        }
    });
}

pub fn create_folder(parent: &Path, base_name: &str) -> Result<PathBuf, String> {
    let mut name = base_name.to_string();
    let mut index = 1;
    let mut path = parent.join(&name);
    while path.exists() {
        name = format!("{base_name} ({index})");
        path = parent.join(&name);
        index += 1;
    }
    std::fs::create_dir(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

pub fn rename_path(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("Name cannot be empty".to_string());
    }
    if new_name.contains(['/', '\\']) {
        return Err("Name cannot contain path separators".to_string());
    }

    let parent = path
        .parent()
        .ok_or_else(|| "Cannot rename a root item".to_string())?;
    let destination = parent.join(new_name);
    if destination.exists() {
        return Err("An item with that name already exists".to_string());
    }
    std::fs::rename(path, &destination).map_err(|error| error.to_string())?;
    Ok(destination)
}

pub fn delete_path(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(path).map_err(|error| error.to_string())
    } else {
        std::fs::remove_file(path).map_err(|error| error.to_string())
    }
}

pub fn copy_path(source: &Path, destination_dir: &Path) -> Result<PathBuf, String> {
    let name = source
        .file_name()
        .ok_or_else(|| "Source has no file name".to_string())?
        .to_string_lossy();
    let destination = available_destination(destination_dir, &name);
    copy_path_unchecked(source, &destination)?;
    Ok(destination)
}

fn copy_path_unchecked(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() {
        #[cfg(windows)]
        {
            let target = std::fs::read_link(source).map_err(|error| error.to_string())?;
            std::os::windows::fs::symlink_file(target, destination)
                .map_err(|error| error.to_string())?;
        }
        #[cfg(unix)]
        {
            let target = std::fs::read_link(source).map_err(|error| error.to_string())?;
            std::os::unix::fs::symlink(&target, destination).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    if metadata.is_dir() {
        std::fs::create_dir(destination).map_err(|error| error.to_string())?;
        for item in std::fs::read_dir(source).map_err(|error| error.to_string())? {
            let item = item.map_err(|error| error.to_string())?;
            copy_path_unchecked(&item.path(), &destination.join(item.file_name()))?;
        }
    } else {
        std::fs::copy(source, destination).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn available_destination(directory: &Path, name: &str) -> PathBuf {
    let mut destination = directory.join(name);
    let mut index = 1;
    while destination.exists() {
        destination = directory.join(format!("{name} ({index})"));
        index += 1;
    }
    destination
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_unique_folder() {
        let directory = std::env::temp_dir().join(format!("elora_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        let first = create_folder(&directory, "New folder").unwrap();
        let second = create_folder(&directory, "New folder").unwrap();
        assert_ne!(first, second);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn renames_and_copies_files() {
        let directory =
            std::env::temp_dir().join(format!("elora_test_copy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        let source = directory.join("source.txt");
        std::fs::write(&source, "hello").unwrap();
        let renamed = rename_path(&source, "renamed.txt").unwrap();
        let copy = copy_path(&renamed, &directory).unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "hello");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_invalid_names() {
        let path = std::env::temp_dir().join("elora_invalid_name.txt");
        assert!(rename_path(&path, "").is_err());
        assert!(rename_path(&path, "bad/name").is_err());
        assert!(rename_path(&path, "bad\\name").is_err());
    }

    #[test]
    fn reads_existing_folder_and_rejects_missing_folder() {
        let folder = std::env::temp_dir();
        assert!(read_directory(&folder, false).is_ok());

        let missing = folder.join(format!("elora_missing_folder_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(read_directory(&missing, false).is_err());
    }

    #[test]
    fn filters_dotfiles_unless_hidden_files_are_enabled() {
        let directory =
            std::env::temp_dir().join(format!("elora_hidden_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join(".private"), "").unwrap();
        std::fs::write(directory.join("visible"), "").unwrap();

        let visible = read_directory(&directory, false).unwrap();
        let all = read_directory(&directory, true).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(all.len(), 2);

        std::fs::remove_dir_all(directory).unwrap();
    }
}
