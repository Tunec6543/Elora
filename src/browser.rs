use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use eframe::egui;

use crate::files::{self, FileEntry, SortKey};

type LoadResult = Result<Vec<FileEntry>, String>;

// Состояние загрузки содержимого папки
pub enum LoadState {
    Loading {
        receiver: Receiver<LoadResult>,
        cancellation: Arc<AtomicBool>,
    },
    Ready(Vec<FileEntry>),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum ViewMode {
    Cards,
    List,
}

// Текущая открытая папка и история переходов
pub struct Browser {
    pub path: PathBuf,
    pub state: LoadState,
    pub view_mode: ViewMode,
    pub show_hidden: bool,
    pub selected: Option<PathBuf>,
    pub sort_key: SortKey,
    pub ascending: bool,
    pub search_query: String,
    pub address: String,
    pub status: Option<String>,
    pub editing_name: bool,
    pub name_editor: String,
    pub clipboard: Option<Clipboard>,
    pub delete_confirmation: Option<PathBuf>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

#[derive(Clone)]
pub enum Clipboard {
    Copy(Vec<PathBuf>),
    Cut(Vec<PathBuf>),
}

impl Browser {
    pub fn open(path: PathBuf, ctx: &egui::Context, show_hidden: bool) -> Self {
        let state = if path.is_dir() {
            spawn_load(path.clone(), show_hidden, ctx)
        } else {
            LoadState::Failed(format!("Folder cannot be opened: {}", path.display()))
        };
        let address = path.display().to_string();
        Self {
            path,
            state,
            view_mode: ViewMode::Cards,
            show_hidden,
            selected: None,
            sort_key: SortKey::Name,
            ascending: true,
            search_query: String::new(),
            address,
            status: None,
            editing_name: false,
            name_editor: String::new(),
            clipboard: None,
            delete_confirmation: None,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    // Переход в другую папку с записью в историю
    pub fn navigate(&mut self, path: PathBuf, ctx: &egui::Context) {
        if path == self.path {
            return;
        }
        if !path.is_dir() {
            self.status = Some(format!("Folder cannot be opened: {}", path.display()));
            return;
        }
        self.back.push(self.path.clone());
        self.forward.clear();
        self.load(path, ctx);
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn can_go_up(&self) -> bool {
        self.path.parent().is_some()
    }

    pub fn go_back(&mut self, ctx: &egui::Context) {
        if let Some(previous) = self.back.pop() {
            self.forward.push(self.path.clone());
            self.load(previous, ctx);
        }
    }

    pub fn go_forward(&mut self, ctx: &egui::Context) {
        if let Some(next) = self.forward.pop() {
            self.back.push(self.path.clone());
            self.load(next, ctx);
        }
    }

    pub fn go_up(&mut self, ctx: &egui::Context) {
        if let Some(parent) = self.path.parent() {
            let parent = parent.to_path_buf();
            self.navigate(parent, ctx);
        }
    }

    // Проверка, не завершилась ли фоновая загрузка. Вызывается каждый кадр.
    pub fn poll(&mut self) {
        let (key, ascending) = (self.sort_key, self.ascending);

        let next = match &self.state {
            LoadState::Loading { receiver, .. } => match receiver.try_recv() {
                Ok(Ok(mut entries)) => {
                    files::sort_entries(&mut entries, key, ascending);
                    Some(LoadState::Ready(entries))
                }
                Ok(Err(error)) => Some(LoadState::Failed(error)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(LoadState::Failed("загрузка прервана".to_string()))
                }
            },
            _ => None,
        };

        if let Some(next) = next {
            self.state = next;
        }
    }

    // Клик по заголовку колонки: повторный клик меняет направление сортировки.
    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.ascending = !self.ascending;
        } else {
            self.sort_key = key;
            self.ascending = true;
        }

        let (key, ascending) = (self.sort_key, self.ascending);
        if let LoadState::Ready(entries) = &mut self.state {
            files::sort_entries(entries, key, ascending);
        }
    }

    pub fn select(&mut self, path: PathBuf) {
        self.selected = Some(path);
        self.editing_name = false;
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.cancel_current_load();
        self.state = spawn_load(self.path.clone(), self.show_hidden, ctx);
    }

    pub fn set_show_hidden(&mut self, show_hidden: bool, ctx: &egui::Context) {
        if self.show_hidden != show_hidden {
            self.show_hidden = show_hidden;
            self.refresh(ctx);
        }
    }

    pub fn set_address(&mut self, address: String, ctx: &egui::Context) -> Result<(), String> {
        let path = PathBuf::from(address.trim());
        if !path.exists() {
            return Err("Path does not exist".to_string());
        }
        if !path.is_dir() {
            return Err("Path is not a folder".to_string());
        }
        self.navigate(path, ctx);
        Ok(())
    }

    // Выбранный элемент текущей папки, если он есть в списке.
    pub fn selected_entry(&self) -> Option<&FileEntry> {
        let selected = self.selected.as_ref()?;
        match &self.state {
            LoadState::Ready(entries) => entries.iter().find(|entry| &entry.path == selected),
            _ => None,
        }
    }

    fn load(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.cancel_current_load();
        self.state = spawn_load(path.clone(), self.show_hidden, ctx);
        self.path = path;
        self.address = self.path.display().to_string();
        self.selected = None;
        self.editing_name = false;
        self.search_query.clear();
    }

    fn cancel_current_load(&mut self) {
        if let LoadState::Loading { cancellation, .. } = &self.state {
            cancellation.store(true, Ordering::Relaxed);
        }
    }
}

// Чтение папки в отдельном потоке, чтобы интерфейс не зависал.
// Старый приёмник при переходе отбрасывается, и результат устаревшей загрузки игнорируется.
fn spawn_load(path: PathBuf, show_hidden: bool, ctx: &egui::Context) -> LoadState {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    let cancellation = Arc::new(AtomicBool::new(false));
    let worker_cancellation = Arc::clone(&cancellation);

    std::thread::spawn(move || {
        let result =
            files::read_directory_cancellable(&path, show_hidden, Some(&worker_cancellation));
        let _ = sender.send(result);
        ctx.request_repaint();
    });

    LoadState::Loading {
        receiver,
        cancellation,
    }
}
