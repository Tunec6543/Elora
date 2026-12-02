use std::path::PathBuf;

use eframe::egui::{self, Align2, FontId, Rect, Sense, pos2, vec2};

use crate::browser::{Browser, LoadState, ViewMode};
use crate::files::{FileEntry, SortKey};
use crate::format::{format_modified, format_size};
use crate::i18n::{self, Language};
use crate::theme::{
    self, ACCENT, ACCENT_SOFT, BACKGROUND, BORDER, HOVER, MUTED, PAGE_MOTION, SHORT_MOTION, TEXT,
    WHITE,
};
use crate::ui::file_icon::FileIconCache;
use crate::ui::icons::{self, Icon};

const CARD_HEIGHT: f32 = 94.0;
const CARD_GAP: f32 = 12.0;
const MIN_CARD_WIDTH: f32 = 220.0;
const LIST_ROW_HEIGHT: f32 = 42.0;

/// Действия, которые страница папки запрашивает у приложения.
pub enum FolderAction {
    Navigate(PathBuf),
    Open(PathBuf),
    Select(PathBuf),
    Sort(SortKey),
    SetView(ViewMode),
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
    ConfirmDelete,
    CancelDelete,
    Copy,
    Cut,
    Paste,
    ClearStatus,
    FocusAddress,
    FocusSearch,
}

/// Страница с содержимым папки.
pub fn show(
    ui: &mut egui::Ui,
    browser: &Browser,
    file_icons: &mut FileIconCache,
    language: Language,
) -> Option<FolderAction> {
    let mut action = None;

    toolbar(ui, browser, language, &mut action);
    ui.add_space(14.0);

    let frame = theme::surface_frame(egui::Margin::same(20)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());

        match &browser.state {
            LoadState::Loading { .. } => {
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
                    file_list(ui, browser, entries, file_icons, language, &mut action);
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

    if let Some(path) = &browser.delete_confirmation {
        egui::Window::new(i18n::text(
            language,
            "Confirm deletion",
            "Подтверждение удаления",
        ))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            ui.label(i18n::text(
                language,
                "Are you sure you want to permanently delete this item?",
                "Вы действительно хотите безвозвратно удалить этот элемент?",
            ));
            ui.add_space(4.0);
            ui.label(path.display().to_string());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button(i18n::text(language, "Delete", "Удалить"))
                    .clicked()
                {
                    action = Some(FolderAction::ConfirmDelete);
                }
                if ui
                    .button(i18n::text(language, "Cancel", "Отмена"))
                    .clicked()
                {
                    action = Some(FolderAction::CancelDelete);
                }
            });
        });
    }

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
    file_icons: &mut FileIconCache,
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

    let available_width = ui.available_width().max(1.0);
    match browser.view_mode {
        ViewMode::Cards => {
            let columns = (((available_width + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP)).floor()
                as usize)
                .max(1);
            let card_width =
                ((available_width - CARD_GAP * (columns - 1) as f32) / columns as f32).max(1.0);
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
                                        let selected =
                                            browser.selected.as_ref() == Some(&entry.path);
                                        file_card(
                                            ui, entry, selected, card_width, file_icons, language,
                                            action,
                                        );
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
        ViewMode::List => {
            let row_height = LIST_ROW_HEIGHT + ui.spacing().item_spacing.y;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, row_height, visible.len(), |ui, range| {
                    for visible_index in range {
                        let index = visible[visible_index];
                        let entry = &entries[index];
                        let selected = browser.selected.as_ref() == Some(&entry.path);
                        file_row(
                            ui,
                            entry,
                            selected,
                            available_width,
                            file_icons,
                            language,
                            action,
                        );
                    }
                });
        }
    }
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

        ui.add_space(8.0);
        for (mode, label) in [
            (ViewMode::Cards, i18n::text(language, "Cards", "Карточки")),
            (ViewMode::List, i18n::text(language, "List", "Список")),
        ] {
            if ui
                .selectable_label(browser.view_mode == mode, label)
                .clicked()
            {
                *action = Some(FolderAction::SetView(mode));
            }
        }
    });
}

fn file_card(
    ui: &mut egui::Ui,
    entry: &FileEntry,
    selected: bool,
    card_width: f32,
    file_icons: &mut FileIconCache,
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

    let icon_tile = Rect::from_min_size(
        pos2(card_rect.left() + 14.0, card_rect.top() + 14.0),
        vec2(38.0, 38.0),
    );
    painter.rect_filled(
        icon_tile,
        theme::CONTROL_RADIUS,
        ACCENT_SOFT.lerp_to_gamma(BACKGROUND, if entry.is_dir { 0.0 } else { 1.0 }),
    );
    let icon_rect = Rect::from_center_size(icon_tile.center(), vec2(20.0, 20.0));
    let icon_error = paint_entry_icon(painter, entry, icon_rect, file_icons);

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

    if let Some(label) = automatic_category(entry, language) {
        let label_font = FontId::proportional(10.0);
        let galley = painter.layout_no_wrap(label.to_string(), label_font, ACCENT);
        let badge_size = galley.size() + vec2(12.0, 6.0);
        let badge_rect = Rect::from_min_size(
            pos2(name_left, card_rect.top() + 37.0),
            vec2(
                badge_size.x.min((name_right - name_left).max(1.0)),
                badge_size.y,
            ),
        );
        painter.rect_filled(badge_rect, theme::CONTROL_RADIUS, ACCENT_SOFT);
        painter.with_clip_rect(badge_rect.shrink(5.0)).galley(
            badge_rect.left_top() + vec2(6.0, 3.0),
            galley,
            ACCENT,
        );
    }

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

    file_entry_interactions(response, entry, icon_error, language, action);
}

fn file_row(
    ui: &mut egui::Ui,
    entry: &FileEntry,
    selected: bool,
    row_width: f32,
    file_icons: &mut FileIconCache,
    language: Language,
    action: &mut Option<FolderAction>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(row_width, LIST_ROW_HEIGHT), Sense::click());
    let painter = ui.painter();
    let hover_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("file_list_row_hover", entry.path.as_path())),
        response.hovered(),
        SHORT_MOTION,
    );
    let selected_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("file_list_row_selected", entry.path.as_path())),
        selected,
        SHORT_MOTION,
    );
    if hover_amount > 0.01 || selected_amount > 0.01 {
        painter.rect_filled(
            rect,
            theme::CONTROL_RADIUS,
            WHITE
                .lerp_to_gamma(HOVER, hover_amount)
                .lerp_to_gamma(ACCENT_SOFT, selected_amount),
        );
    }

    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(22.0, 22.0));
    let icon_error = paint_entry_icon(painter, entry, icon_rect, file_icons);

    let mut right = rect.right() - 12.0;
    let show_size = row_width >= 430.0;
    let show_modified = row_width >= 600.0;
    if show_size {
        if !entry.is_dir {
            painter.text(
                pos2(right, rect.center().y),
                Align2::RIGHT_CENTER,
                format_size(entry.size),
                FontId::proportional(11.0),
                MUTED,
            );
        }
        right -= 82.0;
    }
    if show_modified {
        painter.text(
            pos2(right, rect.center().y),
            Align2::RIGHT_CENTER,
            format_modified(entry.modified),
            FontId::proportional(11.0),
            MUTED,
        );
        right -= 142.0;
    }

    let label_width = if row_width < 360.0 { 68.0 } else { 92.0 };
    let label_rect = Rect::from_min_max(
        pos2(right - label_width, rect.top() + 7.0),
        pos2(right, rect.bottom() - 7.0),
    );
    if let Some(label) = automatic_category(entry, language) {
        painter.rect_filled(label_rect, theme::CONTROL_RADIUS, ACCENT_SOFT);
        painter.with_clip_rect(label_rect.shrink(4.0)).text(
            label_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(10.0),
            ACCENT,
        );
    }

    let name_left = rect.left() + 42.0;
    let name_right = (label_rect.left() - 10.0).max(name_left);
    painter
        .with_clip_rect(Rect::from_min_max(
            pos2(name_left, rect.top()),
            pos2(name_right, rect.bottom()),
        ))
        .text(
            pos2(name_left, rect.center().y),
            Align2::LEFT_CENTER,
            &entry.name,
            FontId::proportional(13.0),
            TEXT,
        );

    file_entry_interactions(response, entry, icon_error, language, action);
}

fn paint_entry_icon(
    painter: &egui::Painter,
    entry: &FileEntry,
    rect: Rect,
    file_icons: &mut FileIconCache,
) -> Option<String> {
    if entry.is_dir {
        icons::paint(painter, rect, Icon::Folder, ACCENT);
        return None;
    }

    match file_icons.request(&entry.path) {
        Ok(Some(texture)) => {
            painter.image(
                texture,
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                WHITE,
            );
        }
        Ok(None) => icons::paint(painter, rect, Icon::File, MUTED),
        Err(error) => {
            icons::paint(painter, rect, Icon::File, MUTED);
            return Some(error);
        }
    }
    None
}

fn file_entry_interactions(
    response: egui::Response,
    entry: &FileEntry,
    icon_error: Option<String>,
    language: Language,
    action: &mut Option<FolderAction>,
) {
    let link_note = if entry.is_symlink {
        format!(
            "\n{}",
            i18n::text(language, "Symbolic link", "Символическая ссылка")
        )
    } else {
        String::new()
    };
    let tooltip = if let Some(error) = icon_error {
        format!(
            "{}{link_note}\n{}: {error}",
            entry.path.display(),
            i18n::text(
                language,
                "System icon unavailable; using generic icon",
                "Системный значок недоступен; используется стандартный"
            )
        )
    } else {
        format!("{}{link_note}", entry.path.display())
    };
    let response = response
        .on_hover_text(tooltip)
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

fn automatic_category(entry: &FileEntry, language: Language) -> Option<&'static str> {
    if entry.is_dir {
        return None;
    }

    let (english, russian) = match crate::files::FileCategory::from_path(&entry.path) {
        crate::files::FileCategory::Document => ("Document", "Документ"),
        crate::files::FileCategory::Image => ("Image", "Изображение"),
        crate::files::FileCategory::Audio => ("Audio", "Аудио"),
        crate::files::FileCategory::Video => ("Video", "Видео"),
        crate::files::FileCategory::Archive => ("Archive", "Архив"),
        crate::files::FileCategory::Code => ("Code", "Код"),
        crate::files::FileCategory::Other => ("Other", "Другое"),
    };

    Some(i18n::text(language, english, russian))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            name: path.to_string(),
            path: PathBuf::from(path),
            is_dir,
            is_symlink: false,
            size: 0,
            modified: None,
        }
    }

    #[test]
    fn assigns_categories_from_file_extensions_and_leaves_folders_unlabelled() {
        assert_eq!(
            automatic_category(&entry("photo.PNG", false), Language::English),
            Some("Image")
        );
        assert_eq!(
            automatic_category(&entry("notes.md", false), Language::Russian),
            Some("Документ")
        );
        assert_eq!(
            automatic_category(&entry("unknown.bin", false), Language::English),
            Some("Other")
        );
        assert_eq!(
            automatic_category(&entry("Pictures", true), Language::English),
            None
        );
    }
}
