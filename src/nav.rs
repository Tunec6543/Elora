use std::path::PathBuf;

use crate::i18n::{self, Language};
use crate::ui::icons::Icon;

// Страницы приложения. Для Folder путь хранится в Browser.
#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Home,
    Drives,
    Search,
    Settings,
    Folder,
}

impl Page {
    pub fn localized_title(self, language: Language) -> &'static str {
        let (english, russian) = match self {
            Page::Home => ("Home", "Главная"),
            Page::Drives => ("Drives", "Диски"),
            Page::Search => ("Search", "Поиск"),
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
