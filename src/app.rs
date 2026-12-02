use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::browser::{Browser, ViewMode};
use crate::disks::{DiskInfo, load_disks};
use crate::duplicates::{
    self, DuplicateMessage, DuplicateProgress, DuplicateReport, DuplicateTask,
};
use crate::files;
use crate::i18n;
use crate::nav::{NavRequest, Page, Place, default_places};
use crate::preferences::Preferences;
use crate::storage::{self, PulseHistory, StorageAnalysis, StorageStore};
use crate::theme::{self, BACKGROUND};
use crate::ui::drives::{self, DrivesAction, DrivesState};
use crate::ui::folder::{self, FolderAction};
use crate::ui::home::{self, HomeAction};
use crate::ui::search::{self, SearchAction, SearchPageState};
use crate::ui::{file_icon::FileIconCache, placeholder, settings, sidebar};

type OperationResult = (PathBuf, Result<(String, Option<PathBuf>), String>);
type OperationJob = Box<dyn FnOnce() -> Result<(String, Option<PathBuf>), String> + Send>;
type AnalysisResult = Result<(StorageAnalysis, Result<(), String>), String>;
type DiskScanResult = Result<(Vec<DiskInfo>, Option<Result<bool, String>>), String>;
type PulseHistoryResult = Result<PulseHistory, String>;

pub struct EloraApp {
    disks: Vec<DiskInfo>,
    disk_scan: Option<Receiver<DiskScanResult>>,
    storage_store: Option<StorageStore>,
    storage_analysis: Option<StorageAnalysis>,
    analysis_scan: Option<Receiver<AnalysisResult>>,
    storage_error: Option<String>,
    duplicate_task: Option<DuplicateTask>,
    duplicate_progress: DuplicateProgress,
    duplicate_report: Option<DuplicateReport>,
    duplicate_error: Option<String>,
    duplicate_cancel_requested: bool,
    pulse_history: Option<PulseHistory>,
    pulse_history_scan: Option<Receiver<PulseHistoryResult>>,
    pulse_refresh_started: Option<Instant>,
    pulse_error: Option<String>,
    pulse_view_state: crate::ui::pulse::PulseViewState,
    operations: Vec<Receiver<OperationResult>>,
    file_icons: FileIconCache,
    error: Option<String>,
    last_scan: Instant,
    page: Page,
    browser: Option<Browser>,
    places: Vec<Place>,
    preferences: Preferences,
    preferences_error: Option<String>,
    preferences_recovery: bool,
    page_transition_started: Instant,
    drives_state: DrivesState,
    search: SearchPageState,
}

impl EloraApp {
    pub fn new() -> Self {
        let (storage_store, storage_analysis, storage_error) = match StorageStore::open_default() {
            Ok(store) => match store.load_latest_analysis() {
                Ok(analysis) => (Some(store), analysis, None),
                Err(error) => (Some(store), None, Some(error)),
            },
            Err(error) => (None, None, Some(error)),
        };
        let disk_scan = spawn_disk_scan(storage_store.clone());
        let (preferences, preferences_error, preferences_recovery) =
            match Preferences::load_recovering() {
                Ok((preferences, warning)) => {
                    let recovered = warning.is_some();
                    (preferences, warning, recovered)
                }
                Err(error) => (Preferences::default(), Some(error.to_string()), false),
            };
        let search = SearchPageState::from_preferences(&preferences);
        let file_icons = FileIconCache::new();

        Self {
            disks: Vec::new(),
            disk_scan: Some(disk_scan),
            storage_store,
            storage_analysis,
            analysis_scan: None,
            storage_error,
            duplicate_task: None,
            duplicate_progress: DuplicateProgress::default(),
            duplicate_report: None,
            duplicate_error: None,
            duplicate_cancel_requested: false,
            pulse_history: None,
            pulse_history_scan: None,
            pulse_refresh_started: None,
            pulse_error: None,
            pulse_view_state: crate::ui::pulse::PulseViewState::default(),
            operations: Vec::new(),
            file_icons,
            error: None,
            last_scan: Instant::now(),
            page: Page::Home,
            browser: None,
            places: default_places(),
            preferences,
            preferences_error,
            preferences_recovery,
            page_transition_started: Instant::now(),
            drives_state: DrivesState::default(),
            search,
        }
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.page_transition_started = Instant::now();
        }
    }

    fn refresh_disks(&mut self) {
        if self.disk_scan.is_some() {
            return;
        }
        self.last_scan = Instant::now();
        self.disk_scan = Some(spawn_disk_scan(self.storage_store.clone()));
    }

    fn poll_disk_scan(&mut self) {
        let result = match &self.disk_scan {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Drive scan worker stopped unexpectedly".to_string()))
                }
            },
            None => None,
        };
        if let Some(result) = result {
            self.disk_scan = None;
            self.last_scan = Instant::now();
            match result {
                Ok((disks, snapshot_result)) => {
                    self.disks = disks;
                    self.error = None;
                    match snapshot_result {
                        Some(Ok(true)) => self.pulse_refresh_started = None,
                        Some(Ok(false)) | None => {}
                        Some(Err(error)) => self.storage_error = Some(error),
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn start_pulse_history_load(&mut self, ctx: &egui::Context) {
        if self.pulse_history_scan.is_some() {
            return;
        }
        let Some(store) = self.storage_store.clone() else {
            self.pulse_error = Some("Storage database is unavailable".to_string());
            self.pulse_refresh_started = Some(Instant::now());
            return;
        };
        let since = chrono::Utc::now().timestamp() - 30 * 24 * 60 * 60;
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(store.load_pulse_history(since));
            ctx.request_repaint();
        });
        self.pulse_refresh_started = Some(Instant::now());
        self.pulse_history_scan = Some(receiver);
    }

    fn poll_pulse_history(&mut self) {
        let result = match &self.pulse_history_scan {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(
                    "Storage history worker stopped unexpectedly".to_string(),
                )),
            },
            None => None,
        };
        if let Some(result) = result {
            self.pulse_history_scan = None;
            match result {
                Ok(history) => {
                    self.pulse_history = Some(history);
                    self.pulse_error = None;
                }
                Err(error) => self.pulse_error = Some(error),
            }
        }
    }

    fn poll_storage_analysis(&mut self) {
        let result = match &self.analysis_scan {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Storage analysis worker stopped unexpectedly".into()))
                }
            },
            None => None,
        };
        if let Some(result) = result {
            self.analysis_scan = None;
            match result {
                Ok((analysis, save_result)) => {
                    self.storage_analysis = Some(analysis);
                    self.pulse_refresh_started = None;
                    match save_result {
                        Ok(()) => self.storage_error = None,
                        Err(error) => self.storage_error = Some(error),
                    }
                }
                Err(error) => self.storage_error = Some(error),
            }
        }
    }

    fn poll_duplicate_scan(&mut self) {
        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(task) = &self.duplicate_task {
            for _ in 0..16 {
                match task.try_recv() {
                    Ok(message) => {
                        let finished = matches!(message, DuplicateMessage::Finished(_));
                        messages.push(message);
                        if finished {
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for message in messages {
            match message {
                DuplicateMessage::Progress(progress) => self.duplicate_progress = progress,
                DuplicateMessage::Finished(report) => self.duplicate_report = Some(report),
            }
        }

        let joined = self
            .duplicate_task
            .as_mut()
            .and_then(DuplicateTask::join_if_finished);
        if let Some(joined) = joined {
            self.duplicate_task = None;
            self.duplicate_cancel_requested = false;
            match joined {
                Ok(()) if disconnected && self.duplicate_report.is_none() => {
                    self.duplicate_error =
                        Some("Duplicate scan worker stopped unexpectedly".to_string());
                }
                Ok(()) => {}
                Err(error) => self.duplicate_error = Some(error),
            }
        }
    }

    fn start_storage_analysis(&mut self, ctx: &egui::Context) {
        if self.analysis_scan.is_some() || self.duplicate_task.is_some() {
            return;
        }
        if self.disks.is_empty() {
            self.storage_error = Some("No connected drives are available to analyze".to_string());
            return;
        }
        let Some(store) = self.storage_store.clone() else {
            self.storage_error = Some("Storage database is unavailable".to_string());
            return;
        };
        let roots: Vec<PathBuf> = self
            .disks
            .iter()
            .map(|disk| PathBuf::from(&disk.mount_point))
            .collect();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let analysis = storage::analyze_roots(&roots);
            let save_result = store.save_analysis(&analysis);
            let _ = sender.send(Ok((analysis, save_result)));
            ctx.request_repaint();
        });
        self.analysis_scan = Some(receiver);
    }

    fn start_duplicate_scan(&mut self, ctx: &egui::Context) {
        if self.analysis_scan.is_some() || self.duplicate_task.is_some() {
            return;
        }
        if self.disks.is_empty() {
            self.duplicate_error = Some("No connected drives are available to scan".to_string());
            return;
        }
        let roots = self
            .disks
            .iter()
            .map(|disk| PathBuf::from(&disk.mount_point))
            .collect();
        self.duplicate_report = None;
        self.duplicate_error = None;
        self.duplicate_progress = DuplicateProgress::default();
        self.duplicate_cancel_requested = false;
        self.duplicate_task = Some(duplicates::start(roots, ctx.clone()));
    }

    fn cancel_duplicate_scan(&mut self) {
        if let Some(task) = &self.duplicate_task {
            task.cancel();
            self.duplicate_cancel_requested = true;
        }
    }

    fn spawn_operation(&mut self, ctx: &egui::Context, directory: PathBuf, job: OperationJob) {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send((directory, job()));
            ctx.request_repaint();
        });
        self.operations.push(receiver);
    }

    fn poll_operations(&mut self, ctx: &egui::Context) {
        let mut completed = Vec::new();
        let mut index = 0;
        while index < self.operations.len() {
            match self.operations[index].try_recv() {
                Ok(result) => {
                    completed.push(result);
                    self.operations.remove(index);
                }
                Err(TryRecvError::Empty) => index += 1,
                Err(TryRecvError::Disconnected) => {
                    completed.push((
                        self.browser
                            .as_ref()
                            .map(|browser| browser.path.clone())
                            .unwrap_or_default(),
                        Err("File operation worker stopped unexpectedly".to_string()),
                    ));
                    self.operations.remove(index);
                }
            }
        }

        for (directory, result) in completed {
            if let Some(browser) = &mut self.browser {
                if browser.path == directory {
                    match result {
                        Ok((message, selected)) => {
                            browser.status = Some(message);
                            browser.selected = selected;
                        }
                        Err(error) => browser.status = Some(error),
                    }
                    browser.refresh(ctx);
                }
            }
        }
    }

    // Открывает папку: переходит в уже созданный Browser или создаёт новый.
    fn open_folder(&mut self, path: PathBuf, ctx: &egui::Context) {
        if !path.is_dir() {
            self.error = Some(format!(
                "{}: {}",
                i18n::text(
                    self.preferences.language,
                    "Folder cannot be opened",
                    "Не удалось открыть папку"
                ),
                path.display()
            ));
            self.set_page(Page::Home);
            return;
        }
        match &mut self.browser {
            Some(browser) => browser.navigate(path, ctx),
            None => self.browser = Some(Browser::open(path, ctx, self.preferences.show_hidden)),
        }
        self.set_page(Page::Folder);
    }

    fn apply_nav(&mut self, request: NavRequest, ctx: &egui::Context) {
        match request {
            NavRequest::Page(page) => self.set_page(page),
            NavRequest::Folder(path) => self.open_folder(path, ctx),
        }
    }

    fn apply_folder_action(&mut self, action: FolderAction, ctx: &egui::Context) {
        let mut background_job: Option<(PathBuf, OperationJob)> = None;
        if let Some(browser) = &mut self.browser {
            match action {
                FolderAction::Navigate(path) => browser.navigate(path, ctx),
                FolderAction::Open(path) => files::open_with_default_app(path),
                FolderAction::Select(path) => browser.select(path),
                FolderAction::Sort(key) => browser.set_sort(key),
                FolderAction::SetView(mode) => browser.view_mode = mode,
                FolderAction::Back => browser.go_back(ctx),
                FolderAction::Forward => browser.go_forward(ctx),
                FolderAction::Up => browser.go_up(ctx),
                FolderAction::Refresh => browser.refresh(ctx),
                FolderAction::Address(address) => match browser.set_address(address, ctx) {
                    Ok(_) => {}
                    Err(error) => browser.status = Some(error),
                },
                FolderAction::Search(query) => browser.search_query = query,
                FolderAction::NewFolder => {
                    let folder_name =
                        i18n::text(self.preferences.language, "New folder", "Новая папка");
                    let result =
                        files::create_folder(&browser.path, folder_name).and_then(|path| {
                            browser.selected = Some(path.clone());
                            browser.name_editor = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            browser.editing_name = true;
                            Ok(path)
                        });
                    match result {
                        Ok(_) => {
                            browser.status = Some(
                                i18n::text(
                                    self.preferences.language,
                                    "Folder created",
                                    "Папка создана",
                                )
                                .to_string(),
                            )
                        }
                        Err(error) => browser.status = Some(error),
                    }
                    browser.refresh(ctx);
                }
                FolderAction::Rename(name) => {
                    if let Some(path) = browser.selected.clone() {
                        match files::rename_path(&path, name.trim()) {
                            Ok(path) => {
                                browser.selected = Some(path);
                                browser.status = Some(
                                    i18n::text(
                                        self.preferences.language,
                                        "Renamed",
                                        "Переименовано",
                                    )
                                    .to_string(),
                                );
                            }
                            Err(error) => browser.status = Some(error),
                        }
                    }
                    browser.editing_name = false;
                    browser.refresh(ctx);
                }
                FolderAction::BeginRename => {
                    if let Some(path) = browser.selected.clone() {
                        browser.name_editor = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        browser.editing_name = true;
                    }
                }
                FolderAction::Delete => {
                    browser.delete_confirmation = browser.selected.clone();
                }
                FolderAction::ConfirmDelete => {
                    if let Some(path) = browser.delete_confirmation.take() {
                        let directory = browser.path.clone();
                        let language = self.preferences.language;
                        browser.status =
                            Some(i18n::text(language, "Deleting…", "Удаление…").to_string());
                        background_job = Some((
                            directory,
                            Box::new(move || match files::delete_path(&path) {
                                Ok(()) => Ok((
                                    i18n::text(language, "Deleted", "Удалено").to_string(),
                                    None,
                                )),
                                Err(error) => Err(format!(
                                    "{} {}: {error}",
                                    i18n::text(language, "Could not delete", "Не удалось удалить"),
                                    path.display()
                                )),
                            }),
                        ));
                    }
                }
                FolderAction::CancelDelete => {
                    browser.delete_confirmation = None;
                }
                FolderAction::Copy => {
                    if let Some(path) = browser.selected.clone() {
                        browser.clipboard = Some(crate::browser::Clipboard::Copy(vec![path]));
                        browser.status = Some(
                            i18n::text(self.preferences.language, "Copied", "Скопировано")
                                .to_string(),
                        );
                    }
                }
                FolderAction::Cut => {
                    if let Some(path) = browser.selected.clone() {
                        browser.clipboard = Some(crate::browser::Clipboard::Cut(vec![path]));
                        browser.status = Some(
                            i18n::text(
                                self.preferences.language,
                                "Ready to move",
                                "Готово к перемещению",
                            )
                            .to_string(),
                        );
                    }
                }
                FolderAction::Paste => match browser.clipboard.clone() {
                    Some(crate::browser::Clipboard::Copy(paths)) => {
                        let directory = browser.path.clone();
                        let destination = directory.clone();
                        let language = self.preferences.language;
                        browser.status =
                            Some(i18n::text(language, "Copying…", "Копирование…").to_string());
                        background_job = Some((
                            directory,
                            Box::new(move || {
                                let mut copied = 0;
                                let mut selected = None;
                                let mut errors = Vec::new();
                                for path in paths {
                                    match files::copy_path(&path, &destination) {
                                        Ok(path) => {
                                            copied += 1;
                                            selected = Some(path);
                                        }
                                        Err(error) => errors.push(error),
                                    }
                                }
                                if copied == 0 && !errors.is_empty() {
                                    return Err(errors.join("\n"));
                                }
                                let message = format!(
                                    "{}: {copied}{}",
                                    i18n::text(language, "Pasted items", "Вставлено элементов"),
                                    if errors.is_empty() {
                                        String::new()
                                    } else {
                                        format!("\n{}", errors.join("\n"))
                                    }
                                );
                                Ok((message, selected))
                            }),
                        ));
                    }
                    Some(crate::browser::Clipboard::Cut(paths)) => {
                        browser.clipboard = None;
                        let directory = browser.path.clone();
                        let destination = directory.clone();
                        let language = self.preferences.language;
                        browser.status =
                            Some(i18n::text(language, "Moving…", "Перемещение…").to_string());
                        background_job = Some((
                            directory,
                            Box::new(move || {
                                let mut moved = 0;
                                let mut selected = None;
                                let mut errors = Vec::new();
                                for path in paths {
                                    match files::move_path(&path, &destination) {
                                        Ok(path) => {
                                            moved += 1;
                                            selected = Some(path);
                                        }
                                        Err(error) => errors.push(error),
                                    }
                                }
                                if moved == 0 && !errors.is_empty() {
                                    return Err(errors.join("\n"));
                                }
                                let message = format!(
                                    "{}: {moved}{}",
                                    i18n::text(language, "Moved items", "Перемещено элементов"),
                                    if errors.is_empty() {
                                        String::new()
                                    } else {
                                        format!("\n{}", errors.join("\n"))
                                    }
                                );
                                Ok((message, selected))
                            }),
                        ));
                    }
                    None => {
                        browser.status = Some(
                            i18n::text(
                                self.preferences.language,
                                "Clipboard is empty",
                                "Буфер обмена пуст",
                            )
                            .to_string(),
                        )
                    }
                },
                FolderAction::ClearStatus => browser.status = None,
                FolderAction::FocusAddress => ctx.memory_mut(|memory| {
                    memory.request_focus(egui::Id::unique("folder_address"));
                }),
                FolderAction::FocusSearch => ctx.memory_mut(|memory| {
                    memory.request_focus(egui::Id::unique("folder_search"));
                }),
            }
        }
        if let Some((directory, job)) = background_job {
            self.spawn_operation(ctx, directory, job);
        }
    }

    fn apply_search_action(&mut self, action: SearchAction, ctx: &egui::Context) {
        match action {
            SearchAction::Start => self
                .search
                .start(&self.disks, ctx, self.preferences.language),
            SearchAction::Cancel => self.search.cancel(),
            SearchAction::ClearResults => self.search.clear_results(self.preferences.language),
            SearchAction::Open(path) => files::open_with_default_app(path),
            SearchAction::OpenLocation(path) => {
                std::thread::spawn(move || {
                    if let Err(error) = opener::reveal(&path) {
                        eprintln!(
                            "Не удалось открыть расположение {}: {error}",
                            path.display()
                        );
                    }
                });
            }
            SearchAction::Copy(path) => {
                ctx.copy_text(path.display().to_string());
                self.search.status = Some(
                    i18n::text(
                        self.preferences.language,
                        "Path copied to clipboard.",
                        "Путь скопирован в буфер обмена.",
                    )
                    .to_string(),
                );
            }
        }
    }
}

// Горячие клавиши страницы папки:
// Enter — открыть выбранное, Backspace или Alt+← — назад, Alt+→ — вперёд, Alt+↑ — наверх.
fn folder_shortcut(ctx: &egui::Context, browser: &Browser) -> Option<FolderAction> {
    use egui::{Key, Modifiers, PointerButton};

    let wants_keyboard_input = ctx.egui_wants_keyboard_input();
    ctx.input_mut(|input| {
        if input.pointer.button_pressed(PointerButton::Extra1) {
            return Some(FolderAction::Back);
        }
        if input.pointer.button_pressed(PointerButton::Extra2) {
            return Some(FolderAction::Forward);
        }
        if wants_keyboard_input {
            return None;
        }
        if input.consume_key(Modifiers::CTRL, Key::N) {
            return Some(FolderAction::NewFolder);
        }
        if input.consume_key(Modifiers::CTRL, Key::C) {
            return Some(FolderAction::Copy);
        }
        if input.consume_key(Modifiers::CTRL, Key::X) {
            return Some(FolderAction::Cut);
        }
        if input.consume_key(Modifiers::CTRL, Key::V) {
            return Some(FolderAction::Paste);
        }
        if input.consume_key(Modifiers::CTRL, Key::L) {
            return Some(FolderAction::FocusAddress);
        }
        if input.consume_key(Modifiers::CTRL, Key::F) {
            return Some(FolderAction::FocusSearch);
        }
        if input.consume_key(Modifiers::NONE, Key::Enter) {
            return browser.selected_entry().map(|entry| {
                if entry.is_dir {
                    FolderAction::Navigate(entry.path.clone())
                } else {
                    FolderAction::Open(entry.path.clone())
                }
            });
        }
        if input.consume_key(Modifiers::NONE, Key::F2) {
            return Some(FolderAction::BeginRename);
        }
        if input.consume_key(Modifiers::NONE, Key::F5) {
            return Some(FolderAction::Refresh);
        }
        if input.consume_key(Modifiers::NONE, Key::Delete) {
            return Some(FolderAction::Delete);
        }
        if input.consume_key(Modifiers::NONE, Key::Backspace)
            || input.consume_key(Modifiers::ALT, Key::ArrowLeft)
        {
            return Some(FolderAction::Back);
        }
        if input.consume_key(Modifiers::ALT, Key::ArrowRight) {
            return Some(FolderAction::Forward);
        }
        if input.consume_key(Modifiers::ALT, Key::ArrowUp) {
            return Some(FolderAction::Up);
        }
        if input.consume_key(Modifiers::SHIFT, Key::Plus) {
            return Some(FolderAction::SetView(ViewMode::List));
        }
        if input.consume_key(Modifiers::SHIFT, Key::Minus) {
            return Some(FolderAction::SetView(ViewMode::Cards));
        }
        None
    })
}

fn spawn_disk_scan(store: Option<StorageStore>) -> Receiver<DiskScanResult> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = load_disks().map(|disks| {
            let snapshot_result = store.map(|store| store.record_drive_snapshots(&disks));
            (disks, snapshot_result)
        });
        let _ = sender.send(result);
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action_for_mouse_button(button: egui::PointerButton) -> Option<FolderAction> {
        let context = egui::Context::default();
        let browser = Browser::open(std::env::temp_dir(), &context, false);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerButton {
            pos: egui::pos2(0.0, 0.0),
            button,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });

        let mut action = None;
        let mut output = context.run_ui(input, |_| {
            action = folder_shortcut(&context, &browser);
        });
        output.textures_delta.clear();
        action
    }

    fn action_for_key(key: egui::Key, modifiers: egui::Modifiers) -> Option<FolderAction> {
        let context = egui::Context::default();
        let browser = Browser::open(std::env::temp_dir(), &context, false);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });

        let mut action = None;
        let mut output = context.run_ui(input, |_| {
            action = folder_shortcut(&context, &browser);
        });
        output.textures_delta.clear();
        action
    }

    fn action_for_key_with_focused_text_field(
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) -> Option<FolderAction> {
        let context = egui::Context::default();
        let browser = Browser::open(std::env::temp_dir(), &context, false);
        let id = egui::Id::unique("shortcut_text_field");
        let mut text = String::new();
        let mut output = context.run_ui(Default::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(id))
                .request_focus();
        });
        output.textures_delta.clear();

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });

        let mut action = None;
        let mut output = context.run_ui(input, |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(id));
            action = folder_shortcut(&context, &browser);
        });
        output.textures_delta.clear();
        action
    }

    #[test]
    fn folder_shortcuts_do_not_reenter_the_egui_input_lock() {
        let context = egui::Context::default();
        let browser = Browser::open(std::env::temp_dir(), &context, false);

        assert!(folder_shortcut(&context, &browser).is_none());
    }

    #[test]
    fn extra_mouse_buttons_navigate_folder_history() {
        assert!(matches!(
            action_for_mouse_button(egui::PointerButton::Extra1),
            Some(FolderAction::Back)
        ));
        assert!(matches!(
            action_for_mouse_button(egui::PointerButton::Extra2),
            Some(FolderAction::Forward)
        ));
    }

    #[test]
    fn shift_plus_and_minus_switch_file_views() {
        assert!(matches!(
            action_for_key(egui::Key::Plus, egui::Modifiers::SHIFT),
            Some(FolderAction::SetView(ViewMode::List))
        ));
        assert!(matches!(
            action_for_key(egui::Key::Minus, egui::Modifiers::SHIFT),
            Some(FolderAction::SetView(ViewMode::Cards))
        ));
    }

    #[test]
    fn clipboard_shortcuts_are_left_to_focused_text_fields() {
        for key in [egui::Key::C, egui::Key::V, egui::Key::X] {
            assert!(action_for_key_with_focused_text_field(key, egui::Modifiers::CTRL).is_none());
        }
    }
}

impl eframe::App for EloraApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_disk_scan();
        self.poll_storage_analysis();
        self.poll_duplicate_scan();
        self.poll_pulse_history();
        self.poll_operations(ui.ctx());

        // Периодическое обнаружение подключённых и отключённых накопителей.
        if self.last_scan.elapsed() >= Duration::from_secs(2) {
            self.refresh_disks();
        }
        let pulse_refresh_due = self
            .pulse_refresh_started
            .map(|started| started.elapsed() >= Duration::from_secs(60))
            .unwrap_or(true);
        if self.pulse_history_scan.is_none() && pulse_refresh_due {
            self.start_pulse_history_load(ui.ctx());
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));

        // Результат фоновой загрузки папки.
        if let Some(browser) = &mut self.browser {
            browser.poll();
        }
        self.search
            .poll(ui.ctx(), self.preferences.language, &self.disks);
        if self.file_icons.poll(ui.ctx()) {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }

        let mut nav: Option<NavRequest> = None;
        let mut home_action: Option<HomeAction> = None;
        let mut drives_action: Option<DrivesAction> = None;
        let mut folder_action: Option<FolderAction> = None;
        let mut search_action: Option<SearchAction> = None;
        let mut updated_preferences: Option<Preferences> = None;

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(22.0))
            .show(ui, |ui| {
                let available_height = ui.available_height();
                let compact = sidebar::is_compact(ui.available_width());

                ui.horizontal_top(|ui| {
                    // Левая навигационная панель.
                    let current_folder = match (&self.page, &self.browser) {
                        (Page::Folder, Some(browser)) => Some(browser.path.as_path()),
                        _ => None,
                    };
                    nav = sidebar::show(
                        ui,
                        compact,
                        available_height,
                        &self.page,
                        current_folder,
                        &self.places,
                        self.preferences.language,
                    );

                    ui.add_space(sidebar::gap(compact));

                    // Остаток ширины отдаём основной области — без искусственного минимума,
                    // который раньше выталкивал интерфейс за границы небольшого окна.
                    let content_width = ui.available_width().max(1.0);

                    // Основная область приложения.
                    ui.allocate_ui_with_layout(
                        egui::vec2(content_width, available_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let progress = (self.page_transition_started.elapsed().as_secs_f32()
                                / theme::PAGE_MOTION)
                                .clamp(0.0, 1.0);
                            let eased_progress = 1.0 - (1.0 - progress).powi(2);
                            if progress < 1.0 {
                                ui.ctx().request_repaint_after(Duration::from_millis(16));
                            }
                            ui.add_space((1.0 - eased_progress) * 10.0);

                            match (&self.page, &self.browser) {
                                (Page::Home, _) => {
                                    home_action = home::show(
                                        ui,
                                        &self.disks,
                                        self.error.as_deref(),
                                        self.disk_scan.is_some(),
                                        home::StorageState {
                                            analysis: self.storage_analysis.as_ref(),
                                            scanning: self.analysis_scan.is_some(),
                                            error: self.storage_error.as_deref(),
                                            duplicate_scanning: self.duplicate_task.is_some(),
                                            duplicate_progress: &self.duplicate_progress,
                                            duplicate_report: self.duplicate_report.as_ref(),
                                            duplicate_error: self.duplicate_error.as_deref(),
                                            duplicate_cancel_requested: self
                                                .duplicate_cancel_requested,
                                            pulse_history: self.pulse_history.as_ref(),
                                            pulse_loading: self.pulse_history_scan.is_some(),
                                            pulse_error: self.pulse_error.as_deref(),
                                            pulse_state: &mut self.pulse_view_state,
                                        },
                                        &self.places,
                                        self.preferences.language,
                                    );
                                }
                                (Page::Folder, Some(browser)) => {
                                    folder_action = folder::show(
                                        ui,
                                        browser,
                                        &mut self.file_icons,
                                        self.preferences.language,
                                    );
                                }
                                (Page::Search, _) => {
                                    search_action = search::show(
                                        ui,
                                        &mut self.search,
                                        &self.disks,
                                        self.preferences.language,
                                    );
                                }
                                (Page::Settings, _) => {
                                    updated_preferences = settings::show(
                                        ui,
                                        self.preferences.clone(),
                                        self.preferences_error.as_deref(),
                                        self.preferences_recovery,
                                    );
                                }
                                (Page::Drives, _) => {
                                    drives_action = drives::show(
                                        ui,
                                        &self.disks,
                                        self.error.as_deref(),
                                        self.preferences.language,
                                        &mut self.drives_state,
                                    );
                                }
                                (page, _) => placeholder::show(
                                    ui,
                                    page.localized_title(self.preferences.language),
                                    self.preferences.language,
                                ),
                            }
                        },
                    );
                });
            });

        // Действия обрабатываются после отрисовки, когда данные уже не заимствованы.
        let ctx = ui.ctx().clone();
        let mut changed = false;

        let search_drives = self.search.persisted_drives();
        if self.preferences.search_all_drives != self.search.all_drives
            || self.preferences.search_drives != search_drives
        {
            self.preferences.search_all_drives = self.search.all_drives;
            self.preferences.search_drives = search_drives;
            match self.preferences.save() {
                Ok(()) => {
                    self.preferences_error = None;
                    self.search.selection_error = None;
                }
                Err(error) => {
                    self.preferences_error = Some(error.to_string());
                    self.search.selection_error = Some(format!(
                        "{}: {error}",
                        i18n::text(
                            self.preferences.language,
                            "Could not save search drive selection",
                            "Не удалось сохранить выбор дисков поиска"
                        )
                    ));
                }
            }
            changed = true;
        }

        if folder_action.is_none() && self.page == Page::Folder {
            if let Some(browser) = &self.browser {
                folder_action = folder_shortcut(&ctx, browser);
            }
        }

        if let Some(request) = nav {
            self.apply_nav(request, &ctx);
            changed = true;
        }
        if let Some(action) = home_action {
            match action {
                HomeAction::RefreshDrives => self.refresh_disks(),
                HomeAction::AnalyzeStorage => self.start_storage_analysis(&ctx),
                HomeAction::FindDuplicates => self.start_duplicate_scan(&ctx),
                HomeAction::CancelDuplicateScan => self.cancel_duplicate_scan(),
                HomeAction::Search(preset) => {
                    self.search.set_preset(preset.query, preset.mode);
                    self.set_page(Page::Search);
                }
                HomeAction::OpenFolder(path) => self.open_folder(path, &ctx),
            }
            changed = true;
        }
        if let Some(action) = drives_action {
            match action {
                DrivesAction::Refresh => self.refresh_disks(),
                DrivesAction::OpenFolder(path) => self.open_folder(path, &ctx),
            }
            changed = true;
        }
        if let Some(action) = folder_action {
            self.apply_folder_action(action, &ctx);
            changed = true;
        }
        if let Some(action) = search_action {
            self.apply_search_action(action, &ctx);
            changed = true;
        }

        if let Some(preferences) = updated_preferences {
            let show_hidden_changed = preferences.show_hidden != self.preferences.show_hidden;
            self.preferences = preferences;
            match self.preferences.save() {
                Ok(()) => {
                    self.preferences_error = None;
                    self.preferences_recovery = false;
                }
                Err(error) => {
                    self.preferences_error = Some(error.to_string());
                    self.preferences_recovery = false;
                }
            }
            if show_hidden_changed {
                if let Some(browser) = &mut self.browser {
                    browser.set_show_hidden(self.preferences.show_hidden, &ctx);
                }
            }
            changed = true;
        }

        if changed {
            ctx.request_repaint();
        }
    }
}
