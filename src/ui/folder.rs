use std::path::PathBuf;

use eframe::egui::{self, Align2, FontId, Rect, Sense, pos2, vec2};

use crate::browser::{Browser, LoadState};
use crate::files::{FileEntry, SortKey};
use crate::format::{format_modified, format_size};
use crate::i18n::{self, Language};
use crate::theme::{
    self, ACCENT, ACCENT_SOFT, BACKGROUND, BORDER, HOVER, MUTED, PAGE_MOTION, SHORT_MOTION, TEXT,
    WHITE,
};
use crate::ui::icons::{self, Icon};

const CARD_HEIGHT: f32 = 94.0;
const CARD_GAP: f32 = 12.0;
const MIN_CARD_WIDTH: f32 = 220.0;

/// Действия, которые страница папки запрашивает у приложения.
pub enum FolderAction {
    Navigate(PathBuf),
    Open(PathBuf),
    Select(PathBuf),
    Sort(SortKey),
    Back,
    Forward,
    Up,
    Refresh,
    Address(String),
    Search(String),
    NewFolder,
    BeginRename,
    Rename(String),
    Delete,
    Copy,
    Cut,
    Paste,
    ClearStatus,
    FocusAddress,
    FocusSearch,
}

/// Страница с содержимым папки.
pub fn show(ui: &mut egui::Ui, browser: &Browser, language: Language) -> Option<FolderAction> {
    let mut action = None;

    toolbar(ui, browser, language, &mut action);
    ui.add_space(14.0);

    let frame = theme::surface_frame(egui::Margin::same(20)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());

        match &browser.state {
            LoadState::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new(i18n::text(language, "Loading…", "Загрузка…"))
                            .color(MUTED),
                    );
                });
            }
            LoadState::Failed(error) => {
                ui.colored_label(
                    ACCENT,
                    format!(
                        "{}: {error}",
                        i18n::text(
                            language,
                            "Could not open folder",
                            "Не удалось открыть папку"
                        )
                    ),
                );
            }
            LoadState::Ready(entries) => {
                let query = browser.search_query.to_lowercase();
                let visible_count = if query.is_empty() {
                    entries.len()
                } else {
                    entries
                        .iter()
                        .filter(|entry| entry.name.to_lowercase().contains(&query))
                        .count()
                };
                if entries.is_empty() {
                    ui.label(
                        egui::RichText::new(i18n::text(
                            language,
                            "Folder is empty.",
                            "Папка пуста.",
                        ))
                        .color(MUTED),
                    );
                } else if visible_count == 0 {
                    ui.label(
                        egui::RichText::new(i18n::text(
                            language,
                            "No matches found.",
                            "Ничего не найдено.",
                        ))
                        .color(MUTED),
                    );
                } else {
                    file_list(ui, browser, entries, language, &mut action);
                }
            }
        }
    });
    frame.response.context_menu(|ui| {
        if ui
            .button(i18n::text(language, "New folder", "Создать папку"))
            .clicked()
        {
            action = Some(FolderAction::NewFolder);
            ui.close();
        }
        if ui
            .button(i18n::text(language, "Paste", "Вставить"))
            .clicked()
        {
            action = Some(FolderAction::Paste);
            ui.close();
        }
        if ui
            .button(i18n::text(language, "Refresh", "Обновить"))
            .clicked()
        {
            action = Some(FolderAction::Refresh);
            ui.close();
        }
    });

    action
}

// Панель с кнопками навигации и текущим путём.
fn toolbar(
    ui: &mut egui::Ui,
    browser: &Browser,
    language: Language,
    action: &mut Option<FolderAction>,
) {
    let mut address = browser.address.clone();
    let mut search = browser.search_query.clone();
    theme::surface_frame(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                if icon_button(
                    ui,
                    Icon::ArrowLeft,
                    browser.can_go_back(),
                    i18n::text(language, "Back", "Назад"),
                ) {
                    *action = Some(FolderAction::Back);
                }
                if icon_button(
                    ui,
                    Icon::ArrowRight,
                    browser.can_go_forward(),
                    i18n::text(language, "Forward", "Вперёд"),
                ) {
                    *action = Some(FolderAction::Forward);
                }
                if icon_button(
                    ui,
                    Icon::ArrowUp,
                    browser.can_go_up(),
                    i18n::text(language, "Up", "Наверх"),
                ) {
                    *action = Some(FolderAction::Up);
                }

                ui.add_space(8.0);
                let address_width = ui.available_width().max(80.0);
                let address_response = ui.add_sized(
                    [address_width, 30.0],
                    egui::TextEdit::singleline(&mut address)
                        .id(egui::Id::unique("folder_address"))
                        .hint_text(i18n::text(language, "Folder path", "Путь к папке")),
                );
                if matches!(action, Some(FolderAction::FocusAddress)) {
                    address_response.request_focus();
                }
                if address_response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    *action = Some(FolderAction::Address(address.clone()));
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(i18n::text(language, "New", "Создать"))
                    .on_hover_text(i18n::text(language, "Create folder", "Создать папку"))
                    .clicked()
                {
                    *action = Some(FolderAction::NewFolder);
                }
                if ui
                    .button(i18n::text(language, "Rename", "Переименовать"))
                    .clicked()
                {
                    *action = Some(FolderAction::BeginRename);
                }
                if ui
                    .button(i18n::text(language, "Delete", "Удалить"))
                    .clicked()
                {
                    *action = Some(FolderAction::Delete);
                }
                if ui
                    .button(i18n::text(language, "Copy", "Копировать"))
                    .clicked()
                {
                    *action = Some(FolderAction::Copy);
                }
                if ui.button(i18n::text(language, "Cut", "Вырезать")).clicked() {
                    *action = Some(FolderAction::Cut);
                }
                if ui
                    .button(i18n::text(language, "Paste", "Вставить"))
                    .clicked()
                {
                    *action = Some(FolderAction::Paste);
                }
                if ui
                    .button(i18n::text(language, "Refresh", "Обновить"))
                    .clicked()
                {
                    *action = Some(FolderAction::Refresh);
                }
            });

            ui.add_space(6.0);
            let search_response = ui.add_sized(
                [ui.available_width(), 28.0],
                egui::TextEdit::singleline(&mut search)
                    .id(egui::Id::unique("folder_search"))
                    .hint_text(i18n::text(
                        language,
                        "Search current folder",
                        "Поиск в текущей папке",
                    )),
            );
            if matches!(action, Some(FolderAction::FocusSearch)) {
                search_response.request_focus();
            }
            if search_response.changed() {
                *action = Some(FolderAction::Search(search));
            }
        });
    });

    if let Some(status) = &browser.status {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(ACCENT_SOFT)
            .corner_radius(theme::CONTROL_RADIUS)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(status);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button(i18n::text(language, "Dismiss", "Закрыть"))
                            .clicked()
                        {
                            *action = Some(FolderAction::ClearStatus);
                        }
                    });
                });
            });
    }
}

// Квадратная кнопка с нарисованной иконкой. Возвращает true при нажатии.
fn icon_button(ui: &mut egui::Ui, icon: Icon, enabled: bool, tooltip: &str) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), sense);

    let hover_amount = ui.ctx().animate_bool_with_time(
        response.id.with("icon_button_hover"),
        enabled && response.hovered(),
        SHORT_MOTION,
    );
    if hover_amount > 0.01 {
        ui.painter().rect_filled(
            rect,
            theme::CONTROL_RADIUS,
            WHITE.lerp_to_gamma(HOVER, hover_amount),
        );
    }

    let color = if enabled {
        TEXT
    } else {
        egui::Color32::from_gray(190)
    };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(18.0, 18.0)),
        icon,
        color,
    );

    let mut response = response.on_hover_text(tooltip);
    if enabled {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    enabled && response.clicked()
}

// Заголовки колонок и прокручиваемый список. Рисуются только видимые строки.
fn file_list(
    ui: &mut egui::Ui,
    browser: &Browser,
    entries: &[FileEntry],
    language: Language,
    action: &mut Option<FolderAction>,
) {
    sort_controls(ui, browser, language, action);
    ui.add_space(8.0);

    if browser.editing_name {
        let mut name = browser.name_editor.clone();
        ui.horizontal(|ui| {
            ui.label(i18n::text(language, "Name:", "Имя:"));
            let response = ui.add_sized(
                [ui.available_width() - 90.0, 28.0],
                egui::TextEdit::singleline(&mut name).id_source("rename_name"),
            );
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                *action = Some(FolderAction::Rename(name.clone()));
            }
            if ui
                .button(i18n::text(language, "Apply", "Применить"))
                .clicked()
            {
                *action = Some(FolderAction::Rename(name));
            }
        });
        ui.add_space(6.0);
    }

    let query = browser.search_query.to_lowercase();
    let visible: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if query.is_empty() || entry.name.to_lowercase().contains(&query) {
                Some(index)
            } else {
                None
            }
        })
        .collect();

    let grid_width = ui.available_width().max(1.0);
    let columns = (((grid_width + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP)).floor() as usize).max(1);
    let card_width = ((grid_width - CARD_GAP * (columns - 1) as f32) / columns as f32).max(1.0);
    let row_count = visible.len().div_ceil(columns);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(
            ui,
            CARD_HEIGHT + ui.spacing().item_spacing.y,
            row_count,
            |ui, range| {
                for row in range {
                    ui.horizontal(|ui| {
                        for column in 0..columns {
                            let visible_index = row * columns + column;
                            if let Some(&index) = visible.get(visible_index) {
                                let entry = &entries[index];
                                let selected = browser.selected.as_ref() == Some(&entry.path);
                                file_card(ui, entry, selected, card_width, language, action);
                            }
                            if column + 1 < columns {
                                ui.add_space(CARD_GAP);
                            }
                        }
                    });
                }
            },
        );
}

fn sort_controls(
    ui: &mut egui::Ui,
    browser: &Browser,
    language: Language,
    action: &mut Option<FolderAction>,
) {
    ui.horizontal_wrapped(|ui| {
        for (key, title) in [
            (SortKey::Name, i18n::text(language, "NAME", "ИМЯ")),
            (
                SortKey::Modified,
                i18n::text(language, "MODIFIED", "ИЗМЕНЕНО"),
            ),
            (SortKey::Size, i18n::text(language, "SIZE", "РАЗМЕР")),
        ] {
            let active = browser.sort_key == key;
            let arrow = if browser.ascending { "↑" } else { "↓" };
            let label = if active {
                format!("{title} {arrow}")
            } else {
                title.to_string()
            };
            if ui.selectable_label(active, label).clicked() {
                *action = Some(FolderAction::Sort(key));
            }
        }
    });
}

fn file_card(
    ui: &mut egui::Ui,
    entry: &FileEntry,
    selected: bool,
    card_width: f32,
    language: Language,
    action: &mut Option<FolderAction>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(card_width, CARD_HEIGHT), Sense::click());
    let painter = ui.painter();
    let hover_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("file_card_hover", entry.path.as_path())),
        response.hovered(),
        SHORT_MOTION,
    );
    let selected_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("file_card_selected", entry.path.as_path())),
        selected,
        SHORT_MOTION,
    );
    let entrance = ui.ctx().animate_value_with_time(
        ui.make_persistent_id(("file_card_entrance", entry.path.as_path())),
        1.0,
        PAGE_MOTION,
    );
    let card_rect = rect.translate(vec2(0.0, (1.0 - entrance) * 7.0 - hover_amount * 2.0));
    let fill = WHITE
        .lerp_to_gamma(HOVER, hover_amount)
        .lerp_to_gamma(ACCENT_SOFT, selected_amount);
    let border = BORDER.lerp_to_gamma(ACCENT, hover_amount.max(selected_amount));
    painter.rect_filled(card_rect, theme::CONTROL_RADIUS + 2.0, fill);
    painter.rect_stroke(
        card_rect,
        theme::CONTROL_RADIUS + 2.0,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let (icon, icon_color) = if entry.is_dir {
        (Icon::Folder, ACCENT)
    } else {
        (Icon::File, MUTED)
    };
    let icon_tile = Rect::from_min_size(
        pos2(card_rect.left() + 14.0, card_rect.top() + 14.0),
        vec2(38.0, 38.0),
    );
    painter.rect_filled(
        icon_tile,
        theme::CONTROL_RADIUS,
        ACCENT_SOFT.lerp_to_gamma(BACKGROUND, if entry.is_dir { 0.0 } else { 1.0 }),
    );
    icons::paint(
        painter,
        Rect::from_center_size(icon_tile.center(), vec2(20.0, 20.0)),
        icon,
        icon_color,
    );

    let name_left = icon_tile.right() + 12.0;
    let name_right = card_rect.right() - 12.0;
    let name_clip = Rect::from_min_max(
        pos2(name_left, card_rect.top() + 12.0),
        pos2(name_right.max(name_left), card_rect.top() + 54.0),
    );
    painter.with_clip_rect(name_clip).text(
        pos2(name_left, card_rect.top() + 20.0),
        Align2::LEFT_CENTER,
        &entry.name,
        FontId::proportional(13.0),
        TEXT,
    );

    let metadata_clip = Rect::from_min_max(
        pos2(card_rect.left() + 14.0, card_rect.top() + 58.0),
        pos2(card_rect.right() - 14.0, card_rect.bottom() - 8.0),
    );
    let metadata_painter = painter.with_clip_rect(metadata_clip);
    metadata_painter.text(
        pos2(card_rect.left() + 14.0, card_rect.bottom() - 17.0),
        Align2::LEFT_CENTER,
        format_modified(entry.modified),
        FontId::proportional(11.0),
        MUTED,
    );
    if !entry.is_dir {
        metadata_painter.text(
            pos2(card_rect.right() - 14.0, card_rect.bottom() - 17.0),
            Align2::RIGHT_CENTER,
            format_size(entry.size),
            FontId::proportional(11.0),
            MUTED,
        );
    }

    let response = response
        .on_hover_text(entry.path.display().to_string())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.double_clicked() {
        *action = Some(if entry.is_dir {
            FolderAction::Navigate(entry.path.clone())
        } else {
            FolderAction::Open(entry.path.clone())
        });
    } else if response.secondary_clicked() {
        *action = Some(FolderAction::Select(entry.path.clone()));
    } else if response.clicked() {
        *action = Some(FolderAction::Select(entry.path.clone()));
    }

    response.context_menu(|ui| {
        if entry.is_dir {
            if ui.button(i18n::text(language, "Open", "Открыть")).clicked() {
                *action = Some(FolderAction::Navigate(entry.path.clone()));
                ui.close();
            }
        } else if ui.button(i18n::text(language, "Open", "Открыть")).clicked() {
            *action = Some(FolderAction::Open(entry.path.clone()));
            ui.close();
        }

        ui.separator();

        if ui.button(i18n::text(language, "Cut", "Вырезать")).clicked() {
            *action = Some(FolderAction::Cut);
            ui.close();
        }
        if ui
            .button(i18n::text(language, "Copy", "Копировать"))
            .clicked()
        {
            *action = Some(FolderAction::Copy);
            ui.close();
        }
        if ui
            .button(i18n::text(language, "Rename", "Переименовать"))
            .clicked()
        {
            *action = Some(FolderAction::BeginRename);
            ui.close();
        }

        ui.separator();

        if ui
            .button(i18n::text(language, "Delete", "Удалить"))
            .clicked()
        {
            *action = Some(FolderAction::Delete);
            ui.close();
        }
    });
}
