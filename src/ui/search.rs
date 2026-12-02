use std::collections::HashSet;
use std::path::PathBuf;

use eframe::egui;

use crate::disks::DiskInfo;
use crate::format::{format_modified, format_size};
use crate::i18n::{self, Language};
use crate::preferences::Preferences;
use crate::search::engine::{self, SearchMessage, SearchTask};
use crate::search::filters::{FilterError, SearchFilter, SearchMode};
use crate::search::results::{self, ResultSort, ScanReport, SearchResult};
use crate::theme::{self, ACCENT, CRITICAL, MUTED, SUCCESS, TEXT};
use crate::ui::icons::{self, Icon};

const INITIAL_RESULT_LIMIT: usize = 100;
const RESULT_PAGE_SIZE: usize = 100;
const RESULT_ROW_HEIGHT: f32 = 142.0;

pub struct SearchPageState {
    pub query: String,
    pub include_hidden: bool,
    pub all_drives: bool,
    pub selected_drives: HashSet<PathBuf>,
    pub mode: SearchMode,
    pub minimum_size_mb: String,
    pub maximum_size_mb: String,
    pub modified_after: String,
    pub modified_before: String,
    task: Option<SearchTask>,
    pending_report: Option<ScanReport>,
    pending_restart: bool,
    discard_current: bool,
    pub results: Vec<SearchResult>,
    pub report: Option<ScanReport>,
    pub sort: ResultSort,
    ascending: bool,
    visible_limit: usize,
    pub visited_count: usize,
    pub matched_count: usize,
    pub current_drive: Option<PathBuf>,
    pub cancel_requested: bool,
    pub worker_error: Option<String>,
    pub selection_error: Option<String>,
    pub status: Option<String>,
}

impl Default for SearchPageState {
    fn default() -> Self {
        Self {
            query: String::new(),
            include_hidden: false,
            all_drives: false,
            selected_drives: HashSet::new(),
            mode: SearchMode::Automatic,
            minimum_size_mb: String::new(),
            maximum_size_mb: String::new(),
            modified_after: String::new(),
            modified_before: String::new(),
            task: None,
            pending_report: None,
            pending_restart: false,
            discard_current: false,
            results: Vec::new(),
            report: None,
            sort: ResultSort::Name,
            ascending: true,
            visible_limit: INITIAL_RESULT_LIMIT,
            visited_count: 0,
            matched_count: 0,
            current_drive: None,
            cancel_requested: false,
            worker_error: None,
            selection_error: None,
            status: None,
        }
    }
}

pub enum SearchAction {
    Start,
    Cancel,
    ClearResults,
    Open(PathBuf),
    OpenLocation(PathBuf),
    Copy(PathBuf),
}

impl SearchPageState {
    pub fn from_preferences(preferences: &Preferences) -> Self {
        Self {
            all_drives: preferences.search_all_drives,
            selected_drives: preferences.search_drives.iter().cloned().collect(),
            ..Self::default()
        }
    }

    pub fn is_running(&self) -> bool {
        self.task.is_some()
    }

    pub fn persisted_drives(&self) -> Vec<PathBuf> {
        let mut drives: Vec<PathBuf> = self.selected_drives.iter().cloned().collect();
        drives.sort();
        drives
    }

    pub fn selected_roots(&self, disks: &[DiskInfo]) -> Vec<PathBuf> {
        disks
            .iter()
            .map(|disk| PathBuf::from(&disk.mount_point))
            .filter(|root| self.all_drives || self.selected_drives.contains(root))
            .collect()
    }

    pub fn set_preset(&mut self, query: String, mode: SearchMode) {
        self.query = query;
        self.mode = mode;
        self.query_changed();
    }

    pub fn poll(&mut self, ctx: &egui::Context, language: Language, disks: &[DiskInfo]) {
        if self.task.is_none() {
            return;
        }
        let mut messages = Vec::new();
        let mut disconnected = false;
        for _ in 0..16 {
            let result = self.task.as_ref().unwrap().try_recv();
            match result {
                Ok(message) => {
                    let finished = matches!(message, SearchMessage::Finished(_));
                    messages.push(message);
                    if finished {
                        break;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        for message in messages {
            match message {
                SearchMessage::Results(results) if !self.discard_current => {
                    self.matched_count = self
                        .matched_count
                        .max(self.results.len().saturating_add(results.len()));
                    self.results.extend(results);
                }
                SearchMessage::Results(_) => {}
                SearchMessage::Progress(progress) => {
                    if !self.discard_current {
                        self.visited_count = progress.visited_count;
                        self.matched_count = self.matched_count.max(progress.matched_count);
                        self.current_drive = progress.current_drive;
                    }
                }
                SearchMessage::Finished(report) => {
                    self.pending_report = Some(report);
                }
            }
        }

        let joined = self.task.as_mut().and_then(SearchTask::join_if_finished);
        if let Some(joined) = joined {
            self.task = None;
            if let Err(error) = joined {
                self.worker_error = Some(format!(
                    "{}: {error}",
                    i18n::text(
                        language,
                        "Search worker failed",
                        "Рабочий поток поиска завершился с ошибкой"
                    )
                ));
                self.pending_report = None;
                self.pending_restart = false;
                self.cancel_requested = false;
                return;
            }
            if self.pending_restart {
                self.pending_restart = false;
                self.pending_report = None;
                self.cancel_requested = false;
                if !self.query.trim().is_empty() {
                    self.start_now(disks, ctx, language);
                } else {
                    self.discard_current = false;
                }
                return;
            }
            if self.discard_current {
                self.discard_current = false;
                self.pending_report = None;
                self.report = None;
                self.cancel_requested = false;
                return;
            }
            if let Some(report) = self.pending_report.take() {
                self.visited_count = report.visited_count;
                self.matched_count = report.matched_count;
                results::sort_results(&mut self.results, self.sort, self.ascending);
                self.report = Some(report);
                self.current_drive = None;
                self.cancel_requested = false;
                ctx.request_repaint();
                return;
            }
            disconnected = true;
        }

        if disconnected {
            self.task = None;
            self.cancel_requested = false;
            self.worker_error = Some(
                i18n::text(
                    language,
                    "The search worker stopped unexpectedly.",
                    "Рабочий поток поиска неожиданно остановился.",
                )
                .to_string(),
            );
        } else if self.is_running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(10));
        }
    }

    pub fn start(&mut self, disks: &[DiskInfo], ctx: &egui::Context, language: Language) {
        if self.is_running() {
            self.filters_changed();
            return;
        }
        self.start_now(disks, ctx, language);
    }

    fn start_now(&mut self, disks: &[DiskInfo], ctx: &egui::Context, language: Language) {
        let filter = match SearchFilter::parse(
            &self.query,
            self.mode,
            &self.minimum_size_mb,
            &self.maximum_size_mb,
            &self.modified_after,
            &self.modified_before,
        ) {
            Ok(filter) => filter,
            Err(error) => {
                self.worker_error = Some(filter_error_message(error, language).to_string());
                return;
            }
        };
        let roots = self.selected_roots(disks);
        if roots.is_empty() {
            self.worker_error = Some(
                i18n::text(
                    language,
                    "Select at least one connected drive.",
                    "Выберите хотя бы один подключённый диск.",
                )
                .to_string(),
            );
            return;
        }

        self.report = None;
        self.pending_report = None;
        self.worker_error = None;
        self.status = None;
        self.results.clear();
        self.pending_restart = false;
        self.discard_current = false;
        self.cancel_requested = false;
        self.visible_limit = INITIAL_RESULT_LIMIT;
        self.visited_count = 0;
        self.matched_count = 0;
        self.current_drive = None;
        self.task = Some(engine::start(
            roots,
            filter,
            self.include_hidden,
            ctx.clone(),
        ));
    }

    pub fn query_changed(&mut self) {
        self.results.clear();
        self.report = None;
        self.pending_report = None;
        self.visited_count = 0;
        self.matched_count = 0;
        self.current_drive = None;
        self.worker_error = None;
        self.pending_restart = self.is_running();
        self.discard_current = self.is_running();
        if let Some(task) = &self.task {
            self.cancel_requested = true;
            task.cancel();
        }
    }

    pub fn filters_changed(&mut self) {
        self.report = None;
        self.pending_report = None;
        self.results.clear();
        self.visited_count = 0;
        self.matched_count = 0;
        self.current_drive = None;
        self.worker_error = None;
        self.pending_restart = self.is_running();
        self.discard_current = self.is_running();
        if let Some(task) = &self.task {
            self.cancel_requested = true;
            task.cancel();
        }
    }

    pub fn cancel(&mut self) {
        self.pending_restart = false;
        if let Some(task) = &self.task {
            task.cancel();
            self.cancel_requested = true;
        }
    }

    pub fn clear_results(&mut self, language: Language) {
        if self.is_running() {
            return;
        }
        self.results.clear();
        self.report = None;
        self.matched_count = 0;
        self.visited_count = 0;
        self.status =
            Some(i18n::text(language, "Results cleared.", "Результаты очищены.").to_string());
    }
}

fn filter_error_message(error: FilterError, language: Language) -> &'static str {
    match error {
        FilterError::EmptyQuery => i18n::text(
            language,
            "Enter a file name or extension to search.",
            "Введите имя файла или расширение для поиска.",
        ),
        FilterError::InvalidExtension => i18n::text(
            language,
            "Enter a valid extension.",
            "Введите корректное расширение.",
        ),
        FilterError::InvalidSize => i18n::text(
            language,
            "Enter a valid size in MB.",
            "Введите корректный размер в МБ.",
        ),
        FilterError::InvalidDate => i18n::text(
            language,
            "Enter dates as YYYY-MM-DD.",
            "Введите даты в формате ГГГГ-ММ-ДД.",
        ),
        FilterError::InvalidRange => i18n::text(
            language,
            "The filter start must not be after its end.",
            "Начало диапазона не должно быть позже окончания.",
        ),
    }
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut SearchPageState,
    disks: &[DiskInfo],
    language: Language,
) -> Option<SearchAction> {
    if state.is_running() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }

    let mut action = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading(
            egui::RichText::new(i18n::text(language, "File search", "Поиск файлов"))
                .size(theme::PAGE_TITLE_SIZE)
                .strong()
                .color(TEXT),
        );
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "Find files by name or extension across your connected drives.",
                "Находите файлы по имени или расширению на подключённых дисках.",
            ))
            .color(MUTED),
        );
        ui.add_space(14.0);

        search_bar(ui, state, language, &mut action);
        ui.add_space(10.0);
        drive_filter(ui, state, disks, language);
        ui.add_space(8.0);
        options_panel(ui, state, language);
        ui.add_space(14.0);

        if let Some(error) = &state.worker_error {
            theme::notice(ui, error, CRITICAL);
            ui.add_space(8.0);
        }
        if let Some(error) = &state.selection_error {
            theme::notice(ui, error, CRITICAL);
            ui.add_space(8.0);
        }
        if let Some(status) = &state.status {
            theme::notice(ui, status, SUCCESS);
            ui.add_space(8.0);
        }

        if state.is_running() {
            let message = if state.cancel_requested {
                i18n::text(language, "Cancelling search…", "Отмена поиска…")
            } else {
                i18n::text(language, "Searching connected drives…", "Поиск на дисках…")
            };
            theme::loading_notice(
                ui,
                &format!(
                    "{message}  ·  {}: {}  ·  {}: {}",
                    i18n::text(language, "Visited", "Проверено"),
                    state.visited_count,
                    i18n::text(language, "Matches", "Совпадений"),
                    state.matched_count,
                ),
            );
            if let Some(drive) = &state.current_drive {
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {}",
                        i18n::text(language, "Current drive", "Текущий диск"),
                        drive.display()
                    ))
                    .size(theme::META_TEXT_SIZE)
                    .color(MUTED),
                );
            }
            ui.add_space(10.0);
        }

        if let Some(report) = &state.report {
            report_notices(ui, report, language);
        }
        if !state.results.is_empty() || state.report.is_some() {
            let running = state.is_running();
            show_results(
                ui,
                &mut state.results,
                state.matched_count,
                state.report.as_ref().is_some_and(|report| report.truncated),
                running,
                &mut state.sort,
                &mut state.ascending,
                &mut state.visible_limit,
                language,
                &mut action,
            );
        } else if !state.is_running() && state.worker_error.is_none() {
            theme::notice(
                ui,
                i18n::text(
                    language,
                    "Enter a name or extension, select drives, then start a search.",
                    "Введите имя или расширение, выберите диски и начните поиск.",
                ),
                MUTED,
            );
        }
    });
    action
}

fn search_bar(
    ui: &mut egui::Ui,
    state: &mut SearchPageState,
    language: Language,
    action: &mut Option<SearchAction>,
) {
    theme::surface_frame(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.horizontal(|ui| {
            icons::show(ui, Icon::Search, 20.0, ACCENT);
            let response = ui.add(
                egui::TextEdit::singleline(&mut state.query)
                    .desired_width(ui.available_width())
                    .hint_text(i18n::text(
                        language,
                        "Name, .png, or png, jpg, webp",
                        "Имя, .png или png, jpg, webp",
                    )),
            );
            if response.changed() {
                state.query_changed();
            }
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                *action = Some(SearchAction::Start);
            }

            if !state.query.is_empty()
                && ui
                    .button(egui::RichText::new("×").size(18.0))
                    .on_hover_text(i18n::text(language, "Clear search", "Очистить поиск"))
                    .clicked()
            {
                state.query.clear();
                state.query_changed();
            }

            if state.is_running() {
                if ui
                    .button(if state.cancel_requested {
                        i18n::text(language, "Cancelling…", "Отмена…")
                    } else {
                        i18n::text(language, "Cancel", "Отменить")
                    })
                    .clicked()
                    && !state.cancel_requested
                {
                    *action = Some(SearchAction::Cancel);
                }
            } else if ui.button(i18n::text(language, "Search", "Найти")).clicked() {
                *action = Some(SearchAction::Start);
            }
        });
    });
}

fn drive_filter(
    ui: &mut egui::Ui,
    state: &mut SearchPageState,
    disks: &[DiskInfo],
    language: Language,
) {
    theme::surface_frame(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(i18n::text(language, "Search in", "Искать на"))
                    .strong()
                    .color(TEXT),
            );
            let mut all_drives = state.all_drives;
            if ui
                .checkbox(
                    &mut all_drives,
                    i18n::text(language, "All drives", "Все диски"),
                )
                .changed()
            {
                state.all_drives = all_drives;
                state.filters_changed();
            }
            for disk in disks {
                let path = PathBuf::from(&disk.mount_point);
                let mut selected = state.all_drives || state.selected_drives.contains(&path);
                if ui
                    .checkbox(&mut selected, format!("{} · {}", disk.title, disk.kind))
                    .changed()
                {
                    if state.all_drives && !selected {
                        state.selected_drives = disks
                            .iter()
                            .map(|disk| PathBuf::from(&disk.mount_point))
                            .collect();
                        state.all_drives = false;
                        state.selected_drives.remove(&path);
                    } else if selected {
                        state.selected_drives.insert(path);
                    } else if !state.all_drives {
                        state.selected_drives.remove(&path);
                    }
                    state.filters_changed();
                }
            }
            if disks.is_empty() {
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "No connected drives.",
                        "Нет подключённых дисков.",
                    ))
                    .color(MUTED),
                );
            }
        });
    });
}

fn options_panel(ui: &mut egui::Ui, state: &mut SearchPageState, language: Language) {
    let before = (
        state.mode,
        state.include_hidden,
        state.minimum_size_mb.clone(),
        state.maximum_size_mb.clone(),
        state.modified_after.clone(),
        state.modified_before.clone(),
    );
    egui::CollapsingHeader::new(i18n::text(language, "Options", "Параметры"))
        .default_open(false)
        .show(ui, |ui| {
            theme::surface_frame(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(i18n::text(language, "Match", "Искать по"));
                    egui::ComboBox::from_id_salt("search_match_mode")
                        .selected_text(match state.mode {
                            SearchMode::Automatic => {
                                i18n::text(language, "Automatic", "Автоматически")
                            }
                            SearchMode::Name => i18n::text(language, "Name", "Имя"),
                            SearchMode::Extension => {
                                i18n::text(language, "Extension", "Расширение")
                            }
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.mode,
                                SearchMode::Automatic,
                                i18n::text(language, "Automatic", "Автоматически"),
                            );
                            ui.selectable_value(
                                &mut state.mode,
                                SearchMode::Name,
                                i18n::text(language, "Name", "Имя"),
                            );
                            ui.selectable_value(
                                &mut state.mode,
                                SearchMode::Extension,
                                i18n::text(language, "Extension", "Расширение"),
                            );
                        });
                    ui.checkbox(
                        &mut state.include_hidden,
                        i18n::text(language, "Include hidden files", "Включать скрытые файлы"),
                    );
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(i18n::text(language, "Size (MB)", "Размер (МБ)"));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.minimum_size_mb)
                            .desired_width(64.0)
                            .hint_text(i18n::text(language, "Min", "От")),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.maximum_size_mb)
                            .desired_width(64.0)
                            .hint_text(i18n::text(language, "Max", "До")),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(i18n::text(
                        language,
                        "Modified (YYYY-MM-DD)",
                        "Изменён (ГГГГ-ММ-ДД)",
                    ));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.modified_after)
                            .desired_width(96.0)
                            .hint_text(i18n::text(language, "After", "После")),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.modified_before)
                            .desired_width(96.0)
                            .hint_text(i18n::text(language, "Before", "До")),
                    );
                });
            });
        });
    if before
        != (
            state.mode,
            state.include_hidden,
            state.minimum_size_mb.clone(),
            state.maximum_size_mb.clone(),
            state.modified_after.clone(),
            state.modified_before.clone(),
        )
    {
        state.filters_changed();
    }
}

fn report_notices(ui: &mut egui::Ui, report: &ScanReport, language: Language) {
    if report.cancelled {
        theme::notice(
            ui,
            i18n::text(language, "Search cancelled.", "Поиск отменён."),
            MUTED,
        );
        ui.add_space(8.0);
    }
    if !report.disconnected_drives.is_empty() {
        let paths = report
            .disconnected_drives
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        theme::notice(
            ui,
            &format!(
                "{}: {paths}",
                i18n::text(
                    language,
                    "Disconnected or unavailable drives were skipped",
                    "Отключённые или недоступные диски пропущены"
                )
            ),
            CRITICAL,
        );
        ui.add_space(8.0);
    }
    if report.has_access_errors() {
        let paths = report
            .inaccessible_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let details = if paths.is_empty() {
            String::new()
        } else {
            format!(": {paths}")
        };
        theme::notice(
            ui,
            &format!(
                "{}: {}{details}",
                i18n::text(
                    language,
                    "Some paths could not be read",
                    "Не удалось прочитать некоторые пути"
                ),
                report.access_error_count
            ),
            CRITICAL,
        );
        ui.add_space(8.0);
    }
}

fn show_results(
    ui: &mut egui::Ui,
    results: &mut Vec<SearchResult>,
    matched_count: usize,
    truncated: bool,
    running: bool,
    selected_sort: &mut ResultSort,
    ascending: &mut bool,
    visible_limit: &mut usize,
    language: Language,
    action: &mut Option<SearchAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "{}: {}",
                i18n::text(language, "Results", "Результаты"),
                matched_count
            ))
            .strong()
            .color(TEXT),
        );
        if !running
            && ui
                .small_button(i18n::text(language, "Clear results", "Очистить результаты"))
                .clicked()
        {
            *action = Some(SearchAction::ClearResults);
        }
        for (sort, label) in [
            (ResultSort::Name, i18n::text(language, "Name", "Имя")),
            (ResultSort::Size, i18n::text(language, "Size", "Размер")),
            (
                ResultSort::Modified,
                i18n::text(language, "Date modified", "Дата изменения"),
            ),
        ] {
            let title = if *selected_sort == sort {
                format!("{} {}", label, if *ascending { "↑" } else { "↓" })
            } else {
                label.to_string()
            };
            let response = ui
                .add_enabled_ui(!running, |ui| {
                    ui.selectable_label(*selected_sort == sort, title)
                })
                .inner;
            if response.clicked() {
                if *selected_sort == sort {
                    *ascending = !*ascending;
                } else {
                    *selected_sort = sort;
                    *ascending = true;
                }
                results::sort_results(results, *selected_sort, *ascending);
            }
        }
    });
    ui.add_space(8.0);

    if matched_count == 0 {
        theme::notice(
            ui,
            i18n::text(language, "No matches found.", "Совпадений не найдено."),
            MUTED,
        );
        return;
    }

    if truncated {
        theme::notice(
            ui,
            &format!(
                "{}: {}",
                i18n::text(
                    language,
                    "Result storage limit reached",
                    "Достигнут лимит сохранения результатов"
                ),
                results.len()
            ),
            MUTED,
        );
        ui.add_space(8.0);
    }

    let visible_count = (*visible_limit).min(results.len());
    ui.label(
        egui::RichText::new(format!(
            "{} {} {} {}",
            i18n::text(language, "Showing", "Показано"),
            visible_count,
            i18n::text(language, "of", "из"),
            results.len()
        ))
        .size(theme::META_TEXT_SIZE)
        .color(MUTED),
    );

    egui::ScrollArea::vertical()
        .id_salt("global_search_results")
        .auto_shrink([false, false])
        .show_rows(ui, RESULT_ROW_HEIGHT, visible_count, |ui, rows| {
            for index in rows {
                if let Some(result) = results.get(index) {
                    result_card(ui, result, language, action);
                    ui.add_space(6.0);
                }
            }
        });

    if visible_count < results.len()
        && ui
            .button(i18n::text(language, "Load more", "Загрузить ещё"))
            .clicked()
    {
        *visible_limit = (*visible_limit + RESULT_PAGE_SIZE).min(results.len());
    }
}

fn result_card(
    ui: &mut egui::Ui,
    result: &SearchResult,
    language: Language,
    action: &mut Option<SearchAction>,
) {
    theme::surface_frame(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let category = crate::files::FileCategory::from_path(&result.path);
            let icon = match category {
                crate::files::FileCategory::Document => Icon::Documents,
                crate::files::FileCategory::Image => Icon::Pictures,
                crate::files::FileCategory::Audio => Icon::Downloads,
                crate::files::FileCategory::Video => Icon::Pictures,
                crate::files::FileCategory::Archive => Icon::Drives,
                crate::files::FileCategory::Code | crate::files::FileCategory::Other => Icon::File,
            };
            icons::show(ui, icon, 22.0, ACCENT);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(&result.name).strong().color(TEXT));
                let extension = result
                    .extension
                    .as_deref()
                    .map(|value| format!(".{value}"))
                    .unwrap_or_else(|| {
                        i18n::text(language, "No extension", "Без расширения").to_string()
                    });
                ui.label(
                    egui::RichText::new(format!(
                        "{}  ·  {}  ·  {}",
                        extension,
                        format_size(result.size),
                        format_modified(result.modified)
                    ))
                    .size(theme::META_TEXT_SIZE)
                    .color(MUTED),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {}",
                        i18n::text(language, "Drive", "Диск"),
                        result.drive.display()
                    ))
                    .size(theme::META_TEXT_SIZE)
                    .color(MUTED),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(result.path.display().to_string())
                            .size(theme::META_TEXT_SIZE)
                            .color(MUTED),
                    )
                    .truncate(),
                );
            });
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .small_button(i18n::text(language, "Open", "Открыть"))
                .clicked()
            {
                *action = Some(SearchAction::Open(result.path.clone()));
            }
            if ui
                .small_button(i18n::text(
                    language,
                    "Open location",
                    "Открыть расположение",
                ))
                .clicked()
            {
                *action = Some(SearchAction::OpenLocation(result.path.clone()));
            }
            if ui
                .small_button(i18n::text(language, "Copy path", "Копировать путь"))
                .clicked()
            {
                *action = Some(SearchAction::Copy(result.path.clone()));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(mount_point: &str) -> DiskInfo {
        DiskInfo {
            title: mount_point.to_string(),
            mount_point: mount_point.to_string(),
            device_name: String::new(),
            kind: String::new(),
            file_system: String::new(),
            total: 0,
            available: 0,
            removable: false,
        }
    }

    #[test]
    fn restores_single_and_multiple_drive_selection_and_all_drive_mode() {
        let preferences = Preferences {
            search_drives: vec![PathBuf::from("D:\\")],
            ..Preferences::default()
        };
        let mut state = SearchPageState::from_preferences(&preferences);
        let disks = [disk("C:\\"), disk("D:\\"), disk("E:\\")];

        assert_eq!(state.selected_roots(&disks), vec![PathBuf::from("D:\\")]);
        assert_eq!(state.persisted_drives(), vec![PathBuf::from("D:\\")]);
        state.selected_drives.insert(PathBuf::from("C:\\"));
        assert_eq!(
            state.selected_roots(&disks),
            vec![PathBuf::from("C:\\"), PathBuf::from("D:\\")]
        );

        state.all_drives = true;
        assert_eq!(
            state.selected_roots(&disks),
            vec![
                PathBuf::from("C:\\"),
                PathBuf::from("D:\\"),
                PathBuf::from("E:\\"),
            ]
        );
    }

    #[test]
    fn first_run_has_no_implicit_drive_selection() {
        let state = SearchPageState::default();
        assert!(
            state
                .selected_roots(&[disk("C:\\"), disk("D:\\")])
                .is_empty()
        );
    }

    #[test]
    fn query_changes_discard_old_results_and_restart_after_the_worker_joins() {
        let directory =
            std::env::temp_dir().join(format!("elora_search_query_change_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("old-match.txt"), "").unwrap();
        std::fs::write(directory.join("new-match.log"), "").unwrap();
        for index in 0..2_000 {
            std::fs::write(directory.join(format!("filler-{index}.dat")), "").unwrap();
        }

        let ctx = egui::Context::default();
        let drives = [disk(&directory.display().to_string())];
        let mut state = SearchPageState::default();
        state.query = "old".to_string();
        state.selected_drives.insert(directory.clone());
        state.start(&drives, &ctx, Language::English);
        state.set_preset("log".to_string(), SearchMode::Extension);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while state.is_running() && std::time::Instant::now() < deadline {
            state.poll(&ctx, Language::English, &drives);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(!state.is_running(), "search worker did not terminate");
        assert!(state.report.is_some());
        assert_eq!(state.matched_count, 1);
        assert_eq!(state.results.len(), 1);
        assert_eq!(state.results[0].name, "new-match.log");

        std::fs::remove_dir_all(directory).unwrap();
    }
}
