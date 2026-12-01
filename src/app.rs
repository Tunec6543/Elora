use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::browser::Browser;
use crate::disks::{DiskInfo, load_disks};
use crate::files;
use crate::nav::{NavRequest, Page, Place, default_places};
use crate::theme::BACKGROUND;
use crate::ui::folder::{self, FolderAction};
use crate::ui::home::{self, HomeAction};
use crate::ui::{placeholder, sidebar};

pub struct EloraApp {
    disks: Vec<DiskInfo>,
    error: Option<String>,
    last_scan: Instant,
    page: Page,
    browser: Option<Browser>,
    places: Vec<Place>,
}

impl EloraApp {
    pub fn new() -> Self {
        let (disks, error) = match load_disks() {
            Ok(disks) => (disks, None),
            Err(error) => (Vec::new(), Some(error)),
        };

        Self {
            disks,
            error,
            last_scan: Instant::now(),
            page: Page::Home,
            browser: None,
            places: default_places(),
        }
    }

    fn refresh_disks(&mut self) {
        self.last_scan = Instant::now();

        match load_disks() {
            Ok(disks) => {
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
        match &mut self.browser {
            Some(browser) => browser.navigate(path, ctx),
            None => self.browser = Some(Browser::open(path, ctx)),
        }
        self.page = Page::Folder;
    }

    fn apply_nav(&mut self, request: NavRequest, ctx: &egui::Context) {
        match request {
            NavRequest::Page(page) => self.page = page,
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
                FolderAction::Back => browser.go_back(ctx),
                FolderAction::Forward => browser.go_forward(ctx),
                FolderAction::Up => browser.go_up(ctx),
            }
        }
    }
}

// Горячие клавиши страницы папки:
// Enter — открыть выбранное, Backspace или Alt+← — назад, Alt+→ — вперёд, Alt+↑ — наверх.
fn folder_shortcut(ctx: &egui::Context, browser: &Browser) -> Option<FolderAction> {
    use egui::{Key, Modifiers};

    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::Enter) {
            return browser.selected_entry().map(|entry| {
                if entry.is_dir {
                    FolderAction::Navigate(entry.path.clone())
                } else {
                    FolderAction::Open(entry.path.clone())
                }
            });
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
        None
    })
}

impl eframe::App for EloraApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Периодическое обнаружение подключённых и отключённых накопителей.
        if self.last_scan.elapsed() >= Duration::from_secs(2) {
            self.refresh_disks();
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));

        // Результат фоновой загрузки папки.
        if let Some(browser) = &mut self.browser {
            browser.poll();
        }

        let mut nav: Option<NavRequest> = None;
        let mut home_action: Option<HomeAction> = None;
        let mut folder_action: Option<FolderAction> = None;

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
                    );

                    ui.add_space(sidebar::gap(compact));

                    // Остаток ширины отдаём основной области — без искусственного минимума,
                    // который раньше выталкивал интерфейс за границы небольшого окна.
                    let content_width = ui.available_width().max(1.0);

                    // Основная область приложения.
                    ui.allocate_ui_with_layout(
                        egui::vec2(content_width, available_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| match (&self.page, &self.browser) {
                            (Page::Home, _) => {
                                home_action = home::show(ui, &self.disks, self.error.as_deref());
                            }
                            (Page::Folder, Some(browser)) => {
                                folder_action = folder::show(ui, browser);
                            }
                            (page, _) => placeholder::show(ui, page.title()),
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
                HomeAction::RefreshDrives => self.refresh_disks(),
                HomeAction::OpenFolder(path) => self.open_folder(path, &ctx),
            }
            changed = true;
        }
        if let Some(action) = folder_action {
            self.apply_folder_action(action, &ctx);
            changed = true;
        }

        if changed {
            ctx.request_repaint();
        }
    }
}
