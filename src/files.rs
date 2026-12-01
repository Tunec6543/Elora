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
pub fn read_directory(path: &Path) -> Result<Vec<FileEntry>, String> {
    let read_dir = std::fs::read_dir(path).map_err(|error| error.to_string())?;

    let mut entries = Vec::new();

    for item in read_dir {
        let Ok(item) = item else { continue };
        let Ok(metadata) = item.metadata() else {
            continue;
        };

        entries.push(FileEntry {
            name: item.file_name().to_string_lossy().into_owned(),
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
