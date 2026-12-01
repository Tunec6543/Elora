use std::path::PathBuf;

use eframe::egui::{self, Align2, FontId, Rect, Sense, pos2, vec2};

use crate::browser::{Browser, LoadState};
use crate::files::{FileEntry, SortKey};
use crate::format::{format_modified, format_size};
use crate::theme::{ACCENT, ACCENT_SOFT, BACKGROUND, MUTED, TEXT, WHITE};
use crate::ui::icons::{self, Icon};

const ROW_HEIGHT: f32 = 32.0;
const SIZE_COLUMN: f32 = 90.0;
const DATE_COLUMN: f32 = 150.0;
const ROW_PADDING: f32 = 12.0;

/// Действия, которые страница папки запрашивает у приложения.
pub enum FolderAction {
    Navigate(PathBuf),
    Open(PathBuf),
    Select(PathBuf),
    Sort(SortKey),
    Back,
    Forward,
    Up,
}

/// Страница с содержимым папки.
pub fn show(ui: &mut egui::Ui, browser: &Browser) -> Option<FolderAction> {
    let mut action = None;

    toolbar(ui, browser, &mut action);
    ui.add_space(14.0);

    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(18.0)
        .inner_margin(20.0)
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());

            match &browser.state {
                LoadState::Loading(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new("Загрузка…").color(MUTED));
                    });
                }
                LoadState::Failed(error) => {
                    ui.colored_label(ACCENT, format!("Не удалось открыть папку: {error}"));
                }
                LoadState::Ready(entries) => {
                    if entries.is_empty() {
                        ui.label(egui::RichText::new("Папка пуста.").color(MUTED));
                    } else {
                        file_list(ui, browser, entries, &mut action);
                    }
                }
            }
        });

    action
}

// Панель с кнопками навигации и текущим путём.
fn toolbar(ui: &mut egui::Ui, browser: &Browser, action: &mut Option<FolderAction>) {
    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(15.0)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                if icon_button(ui, Icon::ArrowLeft, browser.can_go_back(), "Назад") {
                    *action = Some(FolderAction::Back);
                }
                if icon_button(ui, Icon::ArrowRight, browser.can_go_forward(), "Вперёд") {
                    *action = Some(FolderAction::Forward);
                }
                if icon_button(ui, Icon::ArrowUp, browser.can_go_up(), "Наверх") {
                    *action = Some(FolderAction::Up);
                }

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(browser.path.display().to_string())
                        .strong()
                        .color(TEXT),
                );
            });
        });
}

// Квадратная кнопка с нарисованной иконкой. Возвращает true при нажатии.
fn icon_button(ui: &mut egui::Ui, icon: Icon, enabled: bool, tooltip: &str) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), sense);

    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 8.0, BACKGROUND);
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
    action: &mut Option<FolderAction>,
) {
    column_header(ui, browser, action);
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, entries.len(), |ui, range| {
            for index in range {
                let entry = &entries[index];
                let selected = browser.selected.as_ref() == Some(&entry.path);
                file_row(ui, entry, selected, action);
            }
        });
}

// Позиции колонок внутри строки: начало имени, правая граница имени,
// начало даты и правый край размера.
fn columns(rect: Rect) -> (f32, f32, f32, f32) {
    let size_right = rect.right() - ROW_PADDING;
    let date_left = size_right - SIZE_COLUMN - DATE_COLUMN;
    let name_left = rect.left() + 38.0;
    let name_right = date_left - ROW_PADDING;
    (name_left, name_right, date_left, size_right)
}

// Заголовки колонок. Клик по заголовку сортирует список.
fn column_header(ui: &mut egui::Ui, browser: &Browser, action: &mut Option<FolderAction>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let (name_left, name_right, date_left, size_right) = columns(rect);

    let cells = [
        (
            SortKey::Name,
            "ИМЯ",
            Align2::LEFT_CENTER,
            pos2(name_left, rect.center().y),
            Rect::from_min_max(pos2(name_left, rect.top()), pos2(name_right, rect.bottom())),
        ),
        (
            SortKey::Modified,
            "ИЗМЕНЕНО",
            Align2::LEFT_CENTER,
            pos2(date_left, rect.center().y),
            Rect::from_min_max(
                pos2(date_left, rect.top()),
                pos2(date_left + DATE_COLUMN - ROW_PADDING, rect.bottom()),
            ),
        ),
        (
            SortKey::Size,
            "РАЗМЕР",
            Align2::RIGHT_CENTER,
            pos2(size_right, rect.center().y),
            Rect::from_min_max(
                pos2(size_right - SIZE_COLUMN, rect.top()),
                pos2(size_right, rect.bottom()),
            ),
        ),
    ];

    for (key, title, anchor, position, hit_rect) in cells {
        let response = ui
            .interact(
                hit_rect,
                ui.make_persistent_id(("sort_column", title)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            *action = Some(FolderAction::Sort(key));
        }

        let active = browser.sort_key == key;
        let color = if active { ACCENT } else { MUTED };
        let painter = ui.painter();
        let text_rect = painter.text(position, anchor, title, FontId::proportional(11.0), color);

        if active {
            // Небольшая стрелка-галочка рядом с названием колонки
            let x = if anchor == Align2::RIGHT_CENTER {
                text_rect.left() - 10.0
            } else {
                text_rect.right() + 10.0
            };
            let y = rect.center().y;
            // Вверх-острый угол «^» для сортировки по возрастанию, «v» — по убыванию
            let (top, bottom) = if browser.ascending {
                (2.0, -2.0)
            } else {
                (-2.0, 2.0)
            };
            let stroke = egui::Stroke::new(1.5, ACCENT);
            painter.line_segment([pos2(x - 4.0, y - bottom), pos2(x, y - top)], stroke);
            painter.line_segment([pos2(x, y - top), pos2(x + 4.0, y - bottom)], stroke);
        }
    }
}

fn file_row(
    ui: &mut egui::Ui,
    entry: &FileEntry,
    selected: bool,
    action: &mut Option<FolderAction>,
) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let (name_left, name_right, date_left, size_right) = columns(rect);
    let painter = ui.painter();
    let font = FontId::proportional(13.0);

    if selected {
        painter.rect_filled(rect, 8.0, ACCENT_SOFT);
    } else if response.hovered() {
        painter.rect_filled(rect, 8.0, BACKGROUND);
    }

    // Иконка
    let (icon, icon_color) = if entry.is_dir {
        (Icon::Folder, ACCENT)
    } else {
        (Icon::File, MUTED)
    };
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(18.0, 18.0));
    icons::paint(painter, icon_rect, icon, icon_color);

    // Имя обрезается по границе колонки
    let name_clip =
        Rect::from_min_max(pos2(name_left, rect.top()), pos2(name_right, rect.bottom()));
    painter.with_clip_rect(name_clip).text(
        pos2(name_left, rect.center().y),
        Align2::LEFT_CENTER,
        &entry.name,
        font.clone(),
        TEXT,
    );

    // Дата и размер
    painter.text(
        pos2(date_left, rect.center().y),
        Align2::LEFT_CENTER,
        format_modified(entry.modified),
        font.clone(),
        MUTED,
    );
    if !entry.is_dir {
        painter.text(
            pos2(size_right, rect.center().y),
            Align2::RIGHT_CENTER,
            format_size(entry.size),
            font,
            MUTED,
        );
    }

    // Одинарный щелчок выделяет, двойной открывает папку или файл
    if response.double_clicked() {
        *action = Some(if entry.is_dir {
            FolderAction::Navigate(entry.path.clone())
        } else {
            FolderAction::Open(entry.path.clone())
        });
    } else if response.clicked() {
        *action = Some(FolderAction::Select(entry.path.clone()));
    }
}
