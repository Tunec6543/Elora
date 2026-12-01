use std::path::Path;

use eframe::egui;

use crate::i18n::{self, Language};
use crate::nav::{NavRequest, Page, Place};
use crate::theme::{self, ACCENT, ACCENT_SOFT, MUTED, SHORT_MOTION, TEXT, WHITE};
use crate::ui::icons::{self, Icon};

/// Ширина окна, ниже которой остаётся компактная панель с иконками.
const COMPACT_BREAKPOINT: f32 = 900.0;

/// На среднем и узком окне оставляем компактную панель с иконками.
pub fn is_compact(available_width: f32) -> bool {
    available_width < COMPACT_BREAKPOINT
}

fn width(compact: bool) -> f32 {
    if compact { 64.0 } else { 205.0 }
}

/// Отступ между боковой панелью и основной областью.
pub fn gap(compact: bool) -> f32 {
    if compact { 12.0 } else { 18.0 }
}

/// Левая навигационная панель. Возвращает запрос на переход, если нажат пункт меню.
pub fn show(
    ui: &mut egui::Ui,
    compact: bool,
    available_height: f32,
    current: &Page,
    current_folder: Option<&Path>,
    places: &[Place],
    language: Language,
) -> Option<NavRequest> {
    let sidebar_width = width(compact);
    let mut request = None;

    theme::surface_frame(egui::Margin::same(18)).show(ui, |ui| {
        // Важно: явно задаём вертикальную раскладку.
        // Иначе egui наследует горизонтальную раскладку родителя.
        ui.vertical(|ui| {
            let inner_sidebar_width = sidebar_width - 36.0;
            ui.set_min_width(inner_sidebar_width);
            ui.set_max_width(inner_sidebar_width);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("ELORA")
                    .size(19.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.add_space(if compact { 18.0 } else { 28.0 });
            if !compact {
                section_title(ui, i18n::text(language, "SECTIONS", "РАЗДЕЛЫ"));
            }

            let sections = [
                (Icon::Home, "Home", "Главная", Page::Home),
                (Icon::Spaces, "Spaces", "Пространства", Page::Spaces),
                (
                    Icon::Collections,
                    "Collections",
                    "Коллекции",
                    Page::Collections,
                ),
                (Icon::Recent, "Recent", "Недавние", Page::Recent),
                (Icon::Drives, "Drives", "Диски", Page::Drives),
            ];
            for (icon, english, russian, page) in sections {
                let label = i18n::text(language, english, russian);
                if sidebar_item(ui, icon, label, *current == page, compact) {
                    request = Some(NavRequest::Page(page));
                }
            }

            ui.add_space(if compact { 12.0 } else { 26.0 });
            if !compact {
                section_title(ui, i18n::text(language, "PLACES", "МЕСТА"));
            }
            for place in places {
                let selected = match (current_folder, &place.path) {
                    (Some(folder), Some(path)) => folder == path.as_path(),
                    _ => false,
                };
                let label = match place.label {
                    "Downloads" => i18n::text(language, "Downloads", "Загрузки"),
                    "Documents" => i18n::text(language, "Documents", "Документы"),
                    "Pictures" => i18n::text(language, "Pictures", "Изображения"),
                    label => label,
                };
                if sidebar_item(ui, place.icon, label, selected, compact) {
                    if let Some(path) = &place.path {
                        request = Some(NavRequest::Folder(path.clone()));
                    }
                }
            }

            ui.add_space((available_height * 0.12).clamp(12.0, 80.0));
            ui.separator();
            ui.add_space(10.0);
            if sidebar_item(
                ui,
                Icon::Settings,
                i18n::text(language, "Settings", "Настройки"),
                *current == Page::Settings,
                compact,
            ) {
                request = Some(NavRequest::Page(Page::Settings));
            }
            if !compact {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Beyond Files. Beyond Folders.",
                        "Больше, чем файлы и папки.",
                    ))
                    .size(9.0)
                    .color(MUTED),
                );
            }
        });
    });

    request
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).size(10.0).strong().color(MUTED));
    ui.add_space(10.0);
}

// Один пункт меню. Возвращает true, если на него нажали.
fn sidebar_item(ui: &mut egui::Ui, icon: Icon, label: &str, selected: bool, compact: bool) -> bool {
    let selected_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("nav_selected", label)),
        selected,
        SHORT_MOTION,
    );
    let fill = WHITE.lerp_to_gamma(ACCENT_SOFT, selected_amount);
    let text_color = TEXT.lerp_to_gamma(ACCENT, selected_amount);

    let frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(theme::CONTROL_RADIUS)
        .inner_margin(if compact {
            egui::Margin::symmetric(7, 9)
        } else {
            egui::Margin::symmetric(9, 8)
        });

    let inner = frame.show(ui, |ui| {
        ui.set_min_width(if compact { 28.0 } else { 151.0 });
        ui.horizontal(|ui| {
            icons::show(ui, icon, 18.0, text_color);
            if !compact {
                ui.add_space(7.0);
                let label_text = egui::RichText::new(label).size(12.0).color(text_color);
                if selected {
                    ui.label(label_text.strong());
                } else {
                    ui.label(label_text);
                }
            }
        });
    });

    let mut response = inner
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    if compact {
        response = response.on_hover_text(label);
    }

    let hover_amount = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("nav_hover", label)),
        response.hovered(),
        SHORT_MOTION,
    );
    if hover_amount > 0.01 {
        let rect = response.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + 2.0, rect.top() + 8.0),
                egui::vec2(2.0, (rect.height() - 16.0).max(4.0)),
            ),
            1.0,
            ACCENT.gamma_multiply(hover_amount),
        );
    }

    ui.add_space(3.0);

    response.clicked()
}
