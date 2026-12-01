use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::browser::{Browser, ViewMode};
use crate::disks::{DiskInfo, DiskStatisticsScanner, load_disks};
use crate::files;
use crate::i18n;
use crate::nav::{NavRequest, Page, Place, default_places};
use crate::preferences::Preferences;
use crate::theme::{self, BACKGROUND};
use crate::ui::folder::{self, FolderAction};
use crate::ui::home::{self, HomeAction};
use crate::ui::{file_icon::FileIconCache, placeholder, settings, sidebar};

pub struct EloraApp {
    disks: Vec<DiskInfo>,
    disk_statistics: DiskStatisticsScanner,
    file_icons: FileIconCache,
    error: Option<String>,
    last_scan: Instant,
    page: Page,
    browser: Option<Browser>,
    places: Vec<Place>,
    preferences: Preferences,
    preferences_error: Option<String>,
    page_transition_started: Instant,
}

impl EloraApp {
    pub fn new() -> Self {
        let (disks, error) = match load_disks() {
            Ok(disks) => (disks, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let (preferences, preferences_error) = match Preferences::load() {
            Ok(preferences) => (preferences, None),
            Err(error) => (Preferences::default(), Some(error.to_string())),
        };
        let mut disk_statistics = DiskStatisticsScanner::new();
        disk_statistics.sync_disks(&disks, false);
        let file_icons = FileIconCache::new();

        Self {
            disks,
            disk_statistics,
            file_icons,
            error,
            last_scan: Instant::now(),
            page: Page::Home,
            browser: None,
            places: default_places(),
            preferences,
            preferences_error,
            page_transition_started: Instant::now(),
        }
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.page_transition_started = Instant::now();
        }
    }

    fn refresh_disks(&mut self, refresh_file_statistics: bool) {
        self.last_scan = Instant::now();

        match load_disks() {
            Ok(disks) => {
                self.disk_statistics
                    .sync_disks(&disks, refresh_file_statistics);
                self.disks = disks;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error);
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
                    if let Some(path) = browser.selected.clone() {
                        match files::delete_path(&path) {
                            Ok(_) => {
                                browser.selected = None;
                                browser.status = Some(
                                    i18n::text(self.preferences.language, "Deleted", "Удалено")
                                        .to_string(),
                                );
                            }
                            Err(error) => browser.status = Some(error),
                        }
                        browser.refresh(ctx);
                    }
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
                        let mut copied = 0;
                        let mut error = None;
                        for path in paths {
                            match files::copy_path(&path, &browser.path) {
                                Ok(destination) => {
                                    copied += 1;
                                    browser.selected = Some(destination);
                                }
                                Err(current) => error = Some(current),
                            }
                        }
                        browser.status = error.or_else(|| {
                            Some(format!(
                                "{}: {copied}",
                                i18n::text(
                                    self.preferences.language,
                                    "Pasted items",
                                    "Вставлено элементов"
                                )
                            ))
                        });
                        browser.refresh(ctx);
                    }
                    Some(crate::browser::Clipboard::Cut(paths)) => {
                        let mut moved = 0;
                        let mut error = None;
                        for path in paths {
                            if let Some(name) = path.file_name() {
                                let destination = browser.path.join(name);
                                if destination != path {
                                    let destination = if destination.exists() {
                                        let mut index = 1;
                                        loop {
                                            let candidate = browser.path.join(format!(
                                                "{} ({index})",
                                                name.to_string_lossy()
                                            ));
                                            if !candidate.exists() {
                                                break candidate;
                                            }
                                            index += 1;
                                        }
                                    } else {
                                        destination
                                    };
                                    match std::fs::rename(&path, &destination) {
                                        Ok(_) => {
                                            moved += 1;
                                            browser.selected = Some(destination);
                                        }
                                        Err(current) => error = Some(current.to_string()),
                                    }
                                }
                            }
                        }
                        browser.clipboard = None;
                        browser.status = error.or_else(|| {
                            Some(format!(
                                "{}: {moved}",
                                i18n::text(
                                    self.preferences.language,
                                    "Moved items",
                                    "Перемещено элементов"
                                )
                            ))
                        });
                        browser.refresh(ctx);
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
    }
}

// Горячие клавиши страницы папки:
// Enter — открыть выбранное, Backspace или Alt+← — назад, Alt+→ — вперёд, Alt+↑ — наверх.
fn folder_shortcut(ctx: &egui::Context, browser: &Browser) -> Option<FolderAction> {
    use egui::{Key, Modifiers, PointerButton};

    let wants_keyboard_input = ctx.egui_wants_keyboard_input();
    ctx.input_mut(|input| {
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
        if input.pointer.button_pressed(PointerButton::Extra1) {
            return Some(FolderAction::Back);
        }
        if input.pointer.button_pressed(PointerButton::Extra2) {
            return Some(FolderAction::Forward);
        }
        if wants_keyboard_input {
            return None;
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
}

impl eframe::App for EloraApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Периодическое обнаружение подключённых и отключённых накопителей.
        if self.last_scan.elapsed() >= Duration::from_secs(2) {
            self.refresh_disks(false);
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));

        // Результат фоновой загрузки папки.
        if let Some(browser) = &mut self.browser {
            browser.poll();
        }
        if self.disk_statistics.poll() {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        if self.file_icons.poll(ui.ctx()) {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }

        let mut nav: Option<NavRequest> = None;
        let mut home_action: Option<HomeAction> = None;
        let mut folder_action: Option<FolderAction> = None;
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
                                        &self.disk_statistics,
                                        self.error.as_deref(),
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
                                (Page::Settings, _) => {
                                    updated_preferences = settings::show(
                                        ui,
                                        self.preferences,
                                        self.preferences_error.as_deref(),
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
                HomeAction::RefreshDrives => self.refresh_disks(true),
                HomeAction::OpenFolder(path) => self.open_folder(path, &ctx),
            }
            changed = true;
        }
        if let Some(action) = folder_action {
            self.apply_folder_action(action, &ctx);
            changed = true;
        }

        if let Some(preferences) = updated_preferences {
            let show_hidden_changed = preferences.show_hidden != self.preferences.show_hidden;
            self.preferences = preferences;
            match self.preferences.save() {
                Ok(()) => self.preferences_error = None,
                Err(error) => self.preferences_error = Some(error.to_string()),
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
