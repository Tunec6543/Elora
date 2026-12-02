use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::SystemTime;

// Запись о файле или папке
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileCategory {
    Document,
    Image,
    Audio,
    Video,
    Archive,
    Code,
    Other,
}

impl FileCategory {
    pub fn from_path(path: &Path) -> Self {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        match extension.as_str() {
            "pdf" | "doc" | "docx" | "docm" | "odt" | "rtf" | "txt" | "md" | "markdown" | "csv"
            | "xls" | "xlsx" | "xlsm" | "ods" | "ppt" | "pptx" | "odp" | "epub" | "mobi" => {
                Self::Document
            }
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "svg" | "ico"
            | "heic" | "heif" | "avif" | "psd" | "raw" | "dng" => Self::Image,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "mid"
            | "midi" => Self::Audio,
            "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "mpeg" | "mpg" | "3gp"
            | "flv" => Self::Video,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "tbz2" | "txz"
            | "cab" | "iso" | "dmg" => Self::Archive,
            "rs" | "py" | "pyw" | "js" | "jsx" | "ts" | "tsx" | "java" | "c" | "h" | "hpp"
            | "cpp" | "cc" | "cs" | "go" | "rb" | "php" | "swift" | "kt" | "kts" | "vue"
            | "svelte" | "html" | "htm" | "css" | "scss" | "sass" | "less" | "json" | "yaml"
            | "yml" | "toml" | "xml" | "sql" | "sh" | "bash" | "zsh" | "ps1" | "bat" | "cmd"
            | "lua" | "dart" | "ex" | "exs" | "erl" | "hs" | "scala" | "r" | "ipynb" => Self::Code,
            _ => Self::Other,
        }
    }

    pub fn storage_key(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Archive => "archive",
            Self::Code => "code",
            Self::Other => "other",
        }
    }

    pub fn from_storage_key(key: &str) -> Option<Self> {
        Some(match key {
            "document" => Self::Document,
            "image" => Self::Image,
            "audio" => Self::Audio,
            "video" => Self::Video,
            "archive" => Self::Archive,
            "code" => Self::Code,
            "other" => Self::Other,
            _ => return None,
        })
    }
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
pub fn read_directory_cancellable(
    path: &Path,
    show_hidden: bool,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<FileEntry>, String> {
    if cancelled.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
        return Err("Directory loading cancelled".to_string());
    }
    if !path.exists() {
        return Err(format!("Folder no longer exists: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("Not a folder: {}", path.display()));
    }

    let read_dir = std::fs::read_dir(path).map_err(|error| error.to_string())?;

    let mut entries = Vec::new();

    for item in read_dir {
        if cancelled.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            return Err("Directory loading cancelled".to_string());
        }
        let Ok(item) = item else { continue };
        let Ok(metadata) = item.path().symlink_metadata() else {
            continue;
        };

        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_hidden(&name, &metadata) {
            continue;
        }

        let is_symlink = metadata.file_type().is_symlink();
        entries.push(FileEntry {
            name,
            path: item.path(),
            is_dir: if is_symlink {
                item.path().is_dir()
            } else {
                metadata.is_dir()
            },
            is_symlink,
            size: if !is_symlink && metadata.is_file() {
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
    while path_exists(&path) {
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
    if path_exists(&destination) {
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
    let source_metadata = std::fs::symlink_metadata(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    if !destination_dir.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_dir.display()
        ));
    }
    if source_metadata.is_dir() {
        let source_root = std::fs::canonicalize(source).map_err(|error| error.to_string())?;
        let destination_root =
            std::fs::canonicalize(destination_dir).map_err(|error| error.to_string())?;
        if destination_root.starts_with(&source_root) {
            return Err("A folder cannot be copied into itself".to_string());
        }
    }

    let name = source
        .file_name()
        .ok_or_else(|| "Source has no file name".to_string())?
        .to_string_lossy();
    let destination = available_destination(destination_dir, &name);
    if let Err((error, destination_created)) = copy_path_unchecked(source, &destination) {
        let cleanup = if destination_created && path_exists(&destination) {
            delete_path(&destination)
        } else {
            Ok(())
        };
        return Err(match cleanup {
            Ok(()) => format!(
                "Could not copy {} to {}: {error}",
                source.display(),
                destination.display()
            ),
            Err(cleanup_error) => format!(
                "Could not copy {} to {}: {error}; cleanup failed: {cleanup_error}",
                source.display(),
                destination.display()
            ),
        });
    }
    Ok(destination)
}

fn copy_path_unchecked(source: &Path, destination: &Path) -> Result<(), (String, bool)> {
    let metadata = std::fs::symlink_metadata(source)
        .map_err(|error| (format!("{}: {error}", source.display()), false))?;
    if metadata.file_type().is_symlink() {
        #[cfg(windows)]
        {
            let target = std::fs::read_link(source)
                .map_err(|error| (format!("{}: {error}", source.display()), false))?;
            let resolved_target = if target.is_absolute() {
                target.clone()
            } else {
                source
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .join(&target)
            };
            if resolved_target.is_dir() {
                std::os::windows::fs::symlink_dir(target, destination)
                    .map_err(|error| (format!("{}: {error}", destination.display()), false))?;
            } else {
                std::os::windows::fs::symlink_file(target, destination)
                    .map_err(|error| (format!("{}: {error}", destination.display()), false))?;
            }
        }
        #[cfg(unix)]
        {
            let target = std::fs::read_link(source)
                .map_err(|error| (format!("{}: {error}", source.display()), false))?;
            std::os::unix::fs::symlink(&target, destination)
                .map_err(|error| (format!("{}: {error}", destination.display()), false))?;
        }
        return Ok(());
    }
    if metadata.is_dir() {
        std::fs::create_dir(destination)
            .map_err(|error| (format!("{}: {error}", destination.display()), false))?;
        for item in std::fs::read_dir(source)
            .map_err(|error| (format!("{}: {error}", source.display()), true))?
        {
            let item = item.map_err(|error| (format!("{}: {error}", source.display()), true))?;
            copy_path_unchecked(&item.path(), &destination.join(item.file_name()))
                .map_err(|(error, _)| (error, true))?;
        }
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|error| (format!("{}: {error}", destination.display()), false))?;
        std::fs::copy(source, destination)
            .map_err(|error| (format!("{}: {error}", source.display()), true))?;
    }
    Ok(())
}

fn available_destination(directory: &Path, name: &str) -> PathBuf {
    let mut destination = directory.join(name);
    let mut index = 1;
    while path_exists(&destination) {
        destination = directory.join(format!("{name} ({index})"));
        index += 1;
    }
    destination
}

fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

pub fn move_path(source: &Path, destination_dir: &Path) -> Result<PathBuf, String> {
    let metadata = std::fs::symlink_metadata(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    if !destination_dir.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_dir.display()
        ));
    }
    let destination_root =
        std::fs::canonicalize(destination_dir).map_err(|error| error.to_string())?;
    if let Some(parent) = source.parent() {
        let source_parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
        if source_parent == destination_root {
            return Ok(source.to_path_buf());
        }
    }
    if metadata.is_dir() {
        let source_root = std::fs::canonicalize(source).map_err(|error| error.to_string())?;
        if destination_root.starts_with(&source_root) {
            return Err("A folder cannot be moved into itself".to_string());
        }
    }
    let name = source
        .file_name()
        .ok_or_else(|| "Source has no file name".to_string())?
        .to_string_lossy();
    let destination = available_destination(destination_dir, &name);
    std::fs::rename(source, &destination).map_err(|error| {
        format!(
            "Could not move {} to {}: {error}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(destination)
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
        assert!(read_directory_cancellable(&folder, false, None).is_ok());

        let missing = folder.join(format!("elora_missing_folder_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(read_directory_cancellable(&missing, false, None).is_err());
    }

    #[test]
    fn filters_dotfiles_unless_hidden_files_are_enabled() {
        let directory =
            std::env::temp_dir().join(format!("elora_hidden_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join(".private"), "").unwrap();
        std::fs::write(directory.join("visible"), "").unwrap();

        let visible = read_directory_cancellable(&directory, false, None).unwrap();
        let all = read_directory_cancellable(&directory, true, None).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(all.len(), 2);

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn refuses_to_copy_a_directory_into_itself_or_a_descendant() {
        let directory =
            std::env::temp_dir().join(format!("elora_copy_self_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let source = directory.join("source");
        let destination = source.join("nested");
        std::fs::create_dir_all(&destination).unwrap();

        assert!(copy_path(&source, &destination).is_err());
        assert!(!destination.join("source").exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reports_copy_errors_without_leaving_partial_destinations() {
        let directory =
            std::env::temp_dir().join(format!("elora_copy_error_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let destination = directory.join("destination");
        std::fs::create_dir_all(&destination).unwrap();

        let error = copy_path(&directory.join("missing"), &destination).unwrap_err();
        assert!(error.contains("missing"));
        assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copies_symbolic_links_without_copying_their_targets() {
        let directory =
            std::env::temp_dir().join(format!("elora_symlink_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let source_dir = directory.join("source");
        let destination_dir = directory.join("destination");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(&destination_dir).unwrap();
        std::fs::write(source_dir.join("target.txt"), "target").unwrap();
        std::os::unix::fs::symlink("target.txt", source_dir.join("link.txt")).unwrap();

        let copied = copy_path(&source_dir.join("link.txt"), &destination_dir).unwrap();
        assert!(
            std::fs::symlink_metadata(&copied)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_link(&copied).unwrap(),
            PathBuf::from("target.txt")
        );
        assert!(!copied.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lists_directory_and_dangling_symbolic_links_without_following_them() {
        let directory =
            std::env::temp_dir().join(format!("elora_symlink_list_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("target_dir")).unwrap();
        std::os::unix::fs::symlink("target_dir", directory.join("directory_link")).unwrap();
        std::os::unix::fs::symlink("missing_target", directory.join("broken_link")).unwrap();

        let entries = read_directory_cancellable(&directory, true, None).unwrap();
        let directory_link = entries
            .iter()
            .find(|entry| entry.name == "directory_link")
            .unwrap();
        let broken_link = entries
            .iter()
            .find(|entry| entry.name == "broken_link")
            .unwrap();
        assert!(directory_link.is_symlink && directory_link.is_dir);
        assert!(broken_link.is_symlink && !broken_link.is_dir);

        std::fs::remove_dir_all(directory).unwrap();
    }
}
