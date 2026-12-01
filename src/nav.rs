use std::path::PathBuf;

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
