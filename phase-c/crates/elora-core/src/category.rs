//! File categories by extension. Ported from the prototype's `files.rs`.

use std::path::Path;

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
    /// Every category, in a stable order.
    pub const ALL: [FileCategory; 7] = [
        Self::Document,
        Self::Image,
        Self::Audio,
        Self::Video,
        Self::Archive,
        Self::Code,
        Self::Other,
    ];

    pub fn from_path(path: &Path) -> Self {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        Self::from_extension(extension)
    }

    /// `extension` is given without the leading dot; case is ignored.
    pub fn from_extension(extension: &str) -> Self {
        match extension.to_ascii_lowercase().as_str() {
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

    /// Stable key for SQLite and IPC. Never change existing values.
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
        Self::ALL
            .into_iter()
            .find(|category| category.storage_key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension_case_insensitively() {
        assert_eq!(
            FileCategory::from_path(Path::new("a/Report.PDF")),
            FileCategory::Document
        );
        assert_eq!(
            FileCategory::from_path(Path::new("photo.JpG")),
            FileCategory::Image
        );
        assert_eq!(
            FileCategory::from_path(Path::new("song.flac")),
            FileCategory::Audio
        );
        assert_eq!(
            FileCategory::from_path(Path::new("movie.mkv")),
            FileCategory::Video
        );
        assert_eq!(
            FileCategory::from_path(Path::new("backup.7z")),
            FileCategory::Archive
        );
        assert_eq!(
            FileCategory::from_path(Path::new("main.rs")),
            FileCategory::Code
        );
    }

    #[test]
    fn unknown_or_missing_extension_is_other() {
        assert_eq!(
            FileCategory::from_path(Path::new("Makefile")),
            FileCategory::Other
        );
        assert_eq!(
            FileCategory::from_path(Path::new("data.unknownext")),
            FileCategory::Other
        );
        assert_eq!(FileCategory::from_extension(""), FileCategory::Other);
    }

    #[test]
    fn only_the_last_extension_counts() {
        assert_eq!(
            FileCategory::from_path(Path::new("archive.tar.gz")),
            FileCategory::Archive
        );
        assert_eq!(
            FileCategory::from_path(Path::new("notes.txt.exe")),
            FileCategory::Other
        );
    }

    #[test]
    fn storage_keys_round_trip_and_are_unique() {
        for category in FileCategory::ALL {
            assert_eq!(
                FileCategory::from_storage_key(category.storage_key()),
                Some(category)
            );
        }
        assert_eq!(FileCategory::from_storage_key("nope"), None);
        let mut keys: Vec<_> = FileCategory::ALL.iter().map(|c| c.storage_key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), FileCategory::ALL.len());
    }

    #[test]
    fn storage_keys_are_frozen() {
        // These strings are persisted in SQLite. Changing them breaks old databases.
        let keys: Vec<_> = FileCategory::ALL.iter().map(|c| c.storage_key()).collect();
        assert_eq!(
            keys,
            [
                "document", "image", "audio", "video", "archive", "code", "other"
            ]
        );
    }
}
