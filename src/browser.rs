use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;

use crate::files::{self, FileEntry, SortKey};

type LoadResult = Result<Vec<FileEntry>, String>;

// Состояние загрузки содержимого папки
pub enum LoadState {
    Loading(Receiver<LoadResult>),
    Ready(Vec<FileEntry>),
    Failed(String),
}

// Текущая открытая папка и история переходов
pub struct Browser {
    pub path: PathBuf,
    pub state: LoadState,
    pub selected: Option<PathBuf>,
    pub sort_key: SortKey,
    pub ascending: bool,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

impl Browser {
    pub fn open(path: PathBuf, ctx: &egui::Context) -> Self {
        let state = spawn_load(path.clone(), ctx);
        Self {
            path,
            state,
            selected: None,
            sort_key: SortKey::Name,
            ascending: true,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    // Переход в другую папку с записью в историю
    pub fn navigate(&mut self, path: PathBuf, ctx: &egui::Context) {
        if path == self.path {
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
            LoadState::Loading(receiver) => match receiver.try_recv() {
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
        self.state = spawn_load(path.clone(), ctx);
        self.path = path;
        self.selected = None;
    }
}

// Чтение папки в отдельном потоке, чтобы интерфейс не зависал.
// Старый приёмник при переходе отбрасывается, и результат устаревшей загрузки игнорируется.
fn spawn_load(path: PathBuf, ctx: &egui::Context) -> LoadState {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();

    std::thread::spawn(move || {
        let result = files::read_directory(&path);
        let _ = sender.send(result);
        ctx.request_repaint();
    });

    LoadState::Loading(receiver)
}
