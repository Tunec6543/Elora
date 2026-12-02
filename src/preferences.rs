use std::io;
use std::path::PathBuf;

use crate::i18n::Language;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub language: Language,
    pub show_hidden: bool,
    pub search_all_drives: bool,
    pub search_drives: Vec<PathBuf>,
}

impl Preferences {
    pub fn load_recovering() -> io::Result<(Self, Option<String>)> {
        let Some(path) = preferences_path() else {
            return Ok((Self::default(), None));
        };
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((Self::default(), None));
            }
            Err(error) => return Err(error),
        };
        let (preferences, recovered) = Self::parse_recovering(&contents);
        let warning = recovered.then(|| {
            "Some invalid settings were ignored; defaults were used for those values.".to_string()
        });
        Ok((preferences, warning))
    }

    pub fn save(&self) -> io::Result<()> {
        let path = preferences_path()
            .ok_or_else(|| io::Error::other("Configuration directory is unavailable"))?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Configuration path has no parent"))?;
        std::fs::create_dir_all(parent)?;

        std::fs::write(path, self.serialize())
    }

    fn serialize(&self) -> String {
        let language = match self.language {
            Language::English => "en",
            Language::Russian => "ru",
        };
        let mut contents = format!(
            "language={language}\nshow_hidden={}\nsearch_all_drives={}\n",
            self.show_hidden, self.search_all_drives
        );
        let mut search_drives: Vec<String> = self
            .search_drives
            .iter()
            .map(|drive| drive.display().to_string())
            .collect();
        search_drives.sort();
        for drive in search_drives {
            contents.push_str("search_drive=");
            contents.push_str(&drive);
            contents.push('\n');
        }
        contents
    }

    fn parse_recovering(contents: &str) -> (Self, bool) {
        let mut preferences = Self::default();
        let mut recovered = false;
        for line in contents.lines().filter(|line| !line.trim().is_empty()) {
            let Some((key, value)) = line.split_once('=') else {
                recovered = true;
                continue;
            };
            match key.trim() {
                "language" => match value.trim() {
                    "en" => preferences.language = Language::English,
                    "ru" => preferences.language = Language::Russian,
                    _ => {
                        preferences.language = Language::default();
                        recovered = true;
                    }
                },
                "show_hidden" => match value.trim() {
                    "true" => preferences.show_hidden = true,
                    "false" => preferences.show_hidden = false,
                    _ => {
                        preferences.show_hidden = false;
                        recovered = true;
                    }
                },
                "search_all_drives" => match value.trim() {
                    "true" => preferences.search_all_drives = true,
                    "false" => preferences.search_all_drives = false,
                    _ => {
                        preferences.search_all_drives = false;
                        recovered = true;
                    }
                },
                "search_drive" => {
                    if !value.is_empty() {
                        preferences.search_drives.push(PathBuf::from(value));
                    } else {
                        recovered = true;
                    }
                }
                _ => recovered = true,
            }
        }
        (preferences, recovered)
    }
}

fn preferences_path() -> Option<PathBuf> {
    dirs::config_dir().map(|directory| directory.join("Elora").join("settings.ini"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_preferences() {
        let (preferences, recovered) =
            Preferences::parse_recovering("language=ru\nshow_hidden=true\n");
        assert_eq!(preferences.language, Language::Russian);
        assert!(preferences.show_hidden);
        assert!(!recovered);
    }

    #[test]
    fn recovers_valid_settings_when_other_entries_are_corrupted() {
        let (preferences, recovered) =
            Preferences::parse_recovering("language=ru\nshow_hidden=maybe\nbroken\n");
        assert_eq!(preferences.language, Language::Russian);
        assert!(!preferences.show_hidden);
        assert!(recovered);
    }

    #[test]
    fn reads_saved_search_drive_selection_and_keeps_old_settings_compatible() {
        let (preferences, recovered) = Preferences::parse_recovering(
            "language=en\nshow_hidden=false\nsearch_all_drives=false\nsearch_drive=D:/\nsearch_drive=E:/",
        );
        assert_eq!(
            preferences.search_drives,
            vec![PathBuf::from("D:/"), PathBuf::from("E:/")]
        );
        assert!(!preferences.search_all_drives);
        assert!(!recovered);

        let (old_settings, recovered) = Preferences::parse_recovering("language=ru\n");
        assert!(old_settings.search_drives.is_empty());
        assert!(!old_settings.search_all_drives);
        assert!(!recovered);
    }

    #[test]
    fn serializes_and_restores_drive_selection_and_all_drives_mode() {
        let preferences = Preferences {
            search_all_drives: true,
            search_drives: vec![PathBuf::from("D:/"), PathBuf::from("E:/")],
            ..Preferences::default()
        };
        let (restored, recovered) = Preferences::parse_recovering(&preferences.serialize());
        assert_eq!(restored, preferences);
        assert!(!recovered);
    }
}
