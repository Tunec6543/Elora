use std::io;
use std::path::PathBuf;

use crate::i18n::Language;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub language: Language,
    pub show_hidden: bool,
}

impl Preferences {
    pub fn load() -> io::Result<Self> {
        let Some(path) = preferences_path() else {
            return Ok(Self::default());
        };
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        Self::parse(&contents)
    }

    pub fn save(self) -> io::Result<()> {
        let path = preferences_path()
            .ok_or_else(|| io::Error::other("Configuration directory is unavailable"))?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Configuration path has no parent"))?;
        std::fs::create_dir_all(parent)?;

        let language = match self.language {
            Language::English => "en",
            Language::Russian => "ru",
        };
        std::fs::write(
            path,
            format!("language={language}\nshow_hidden={}\n", self.show_hidden),
        )
    }

    fn parse(contents: &str) -> io::Result<Self> {
        let mut preferences = Self::default();
        for line in contents.lines().filter(|line| !line.trim().is_empty()) {
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| io::Error::other("Invalid preference entry"))?;
            match key.trim() {
                "language" => {
                    preferences.language = match value.trim() {
                        "en" => Language::English,
                        "ru" => Language::Russian,
                        _ => return Err(io::Error::other("Unsupported language preference")),
                    };
                }
                "show_hidden" => {
                    preferences.show_hidden = match value.trim() {
                        "true" => true,
                        "false" => false,
                        _ => return Err(io::Error::other("Invalid show_hidden preference")),
                    };
                }
                _ => return Err(io::Error::other("Unknown preference")),
            }
        }
        Ok(preferences)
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
        let preferences = Preferences::parse("language=ru\nshow_hidden=true\n").unwrap();
        assert_eq!(preferences.language, Language::Russian);
        assert!(preferences.show_hidden);
    }

    #[test]
    fn rejects_invalid_preferences() {
        assert!(Preferences::parse("language=fr\n").is_err());
        assert!(Preferences::parse("show_hidden=maybe\n").is_err());
    }
}
