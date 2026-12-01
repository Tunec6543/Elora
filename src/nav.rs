use std::path::PathBuf;

use crate::i18n::{self, Language};
use crate::ui::icons::Icon;

// Страницы приложения. Для Folder путь хранится в Browser.
#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Home,
    Spaces,
    Collections,
    Recent,
    Drives,
    Settings,
    Folder,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Spaces => "Spaces",
            Page::Collections => "Collections",
            Page::Recent => "Recent",
            Page::Drives => "Drives",
            Page::Settings => "Settings",
            Page::Folder => "Folder",
        }
    }

    pub fn localized_title(self, language: Language) -> &'static str {
        let (english, russian) = match self {
            Page::Home => ("Home", "Главная"),
            Page::Spaces => ("Spaces", "Пространства"),
            Page::Collections => ("Collections", "Коллекции"),
            Page::Recent => ("Recent", "Недавние"),
            Page::Drives => ("Drives", "Диски"),
            Page::Settings => ("Settings", "Настройки"),
            Page::Folder => ("Folder", "Папка"),
        };
        i18n::text(language, english, russian)
    }
}

// Запрос на переход, который боковая панель передаёт приложению
pub enum NavRequest {
    Page(Page),
    Folder(PathBuf),
}

// Пользовательская папка в разделе PLACES
pub struct Place {
    pub icon: Icon,
    pub label: &'static str,
    pub path: Option<PathBuf>,
}

pub fn default_places() -> Vec<Place> {
    vec![
        Place {
            icon: Icon::Downloads,
            label: "Downloads",
            path: dirs::download_dir(),
        },
        Place {
            icon: Icon::Documents,
            label: "Documents",
            path: dirs::document_dir(),
        },
        Place {
            icon: Icon::Pictures,
            label: "Pictures",
            path: dirs::picture_dir(),
        },
    ]
}
