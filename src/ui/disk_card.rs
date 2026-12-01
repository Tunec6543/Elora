use eframe::egui;

use crate::disks::{DiskInfo, DiskStatisticsScanner, FileStatisticsState};
use crate::format::format_gb;
use crate::i18n::{self, Language};
use crate::theme::{self, ACCENT, MUTED, SHORT_MOTION, TEXT, WHITE};

// Отрисовка одной карточки накопителя
// Возвращает true, если на карточку нажали
pub fn show(
    ui: &mut egui::Ui,
    disk: &DiskInfo,
    disk_statistics: &DiskStatisticsScanner,
    card_width: f32,
    language: Language,
) -> bool {
    let used = disk.total.saturating_sub(disk.available);
    let device_name = if disk.device_name.is_empty() {
        i18n::text(language, "Unknown", "Неизвестно")
    } else {
        &disk.device_name
    };

    let used_ratio = if disk.total > 0 {
        used as f32 / disk.total as f32
    } else {
        0.0
    };

    // Плавное изменение заполнения диска
    let animated_ratio = ui.ctx().animate_value_with_time(
        ui.scope_id()
            .with(("disk_usage", disk.mount_point.as_str())),
        used_ratio,
        0.45,
    );

    let animated_used = (animated_ratio * disk.total as f32) as u64;

    // Рисуем карточку
    let response = theme::surface_frame(egui::Margin::same(24)).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_min_width(card_width);
            ui.set_max_width(card_width);

            // Верхняя часть
            ui.horizontal(|ui| {
                egui::Frame::new()
                    .fill(ACCENT)
                    .corner_radius(theme::CONTROL_RADIUS + 4.0)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        disk_icon(ui, disk.removable);
                    });

                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            i18n::text(language, "Drive", "Диск"),
                            disk.title
                        ))
                        .size(18.0)
                        .strong()
                        .color(TEXT),
                    );

                    ui.label(
                        egui::RichText::new(&disk.mount_point)
                            .size(13.0)
                            .color(MUTED),
                    );
                });
            });

            ui.add_space(24.0);

            // Использованное пространство
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Used", "Использовано")).color(MUTED),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{:.0}%", animated_ratio * 100.0))
                            .strong()
                            .color(ACCENT),
                    );
                });
            });

            ui.add_space(6.0);

            // Анимированный индикатор
            ui.add(
                egui::ProgressBar::new(animated_ratio)
                    .desired_height(12.0)
                    .fill(ACCENT)
                    .text(format!(
                        "{:.1} GB / {:.1} GB",
                        format_gb(animated_used),
                        format_gb(disk.total),
                    )),
            );

            ui.add_space(12.0);

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Free:", "Свободно:")).color(MUTED),
                );

                ui.label(
                    egui::RichText::new(format!("{:.1} GB", format_gb(disk.available)))
                        .strong()
                        .color(TEXT),
                );
            });

            ui.add_space(24.0);
            ui.separator();
            ui.add_space(12.0);

            // Технические характеристики
            ui.label(
                egui::RichText::new(i18n::text(language, "DETAILS", "ХАРАКТЕРИСТИКИ"))
                    .size(11.0)
                    .strong()
                    .color(MUTED),
            );

            ui.add_space(12.0);

            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(i18n::text(language, "Type", "Тип"))
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.label(if disk.kind == "Removable" {
                        i18n::text(language, "Removable", "Съёмный")
                    } else {
                        &disk.kind
                    });
                });

                ui.add_space(24.0);

                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(i18n::text(
                            language,
                            "File system",
                            "Файловая система",
                        ))
                        .size(12.0)
                        .color(MUTED),
                    );
                    ui.label(if disk.file_system.is_empty() {
                        i18n::text(language, "Unknown", "Неизвестно")
                    } else {
                        &disk.file_system
                    });
                });
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                detail_field(
                    ui,
                    i18n::text(language, "Device", "Устройство"),
                    device_name,
                );
                ui.add_space(16.0);
                detail_field(
                    ui,
                    i18n::text(language, "Temperature", "Температура"),
                    i18n::text(
                        language,
                        "Unavailable from system API",
                        "Недоступна через системный API",
                    ),
                );
            });

            ui.add_space(14.0);
            ui.separator();
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(i18n::text(language, "FILE STATISTICS", "ФАЙЛЫ"))
                    .size(11.0)
                    .strong()
                    .color(MUTED),
            );
            match disk_statistics.state(&disk.mount_point) {
                Some(FileStatisticsState::Scanning { files_seen }) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(format!(
                                "{}: {files_seen}",
                                i18n::text(language, "Scanning files", "Просканировано файлов")
                            ))
                            .color(MUTED),
                        );
                    });
                }
                Some(FileStatisticsState::Ready(statistics)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                statistics.total_files,
                                i18n::text(language, "files", "файлов")
                            ))
                            .strong()
                            .color(TEXT),
                        );
                        if statistics.skipped_entries > 0 {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}: {}",
                                    i18n::text(language, "Skipped", "Пропущено"),
                                    statistics.skipped_entries
                                ))
                                .size(11.0)
                                .color(MUTED),
                            );
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for (file_type, count) in &statistics.by_type {
                            let file_type = match file_type.as_str() {
                                "(no extension)" => {
                                    i18n::text(language, "No extension", "Без расширения")
                                }
                                "Other" => i18n::text(language, "Other", "Другие"),
                                file_type => file_type,
                            };
                            egui::Frame::new()
                                .fill(theme::ACCENT_SOFT)
                                .corner_radius(theme::CONTROL_RADIUS)
                                .inner_margin(egui::Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(format!("{file_type}: {count}"))
                                            .size(11.0)
                                            .color(TEXT),
                                    );
                                });
                        }
                    });
                }
                Some(FileStatisticsState::Failed(error)) => {
                    ui.colored_label(
                        ACCENT,
                        format!(
                            "{}: {error}",
                            i18n::text(language, "File scan failed", "Ошибка сканирования файлов")
                        ),
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new(i18n::text(
                            language,
                            "File scan not started",
                            "Сканирование не запущено",
                        ))
                        .color(MUTED),
                    );
                }
            }
        });
    });

    // Карточка реагирует на нажатие
    let card = response
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    // Плавная реакция рамки при наведении
    let hover = ui.ctx().animate_bool_with_time(
        ui.scope_id()
            .with(("disk_card_hover", disk.mount_point.as_str())),
        card.hovered(),
        SHORT_MOTION,
    );

    let border_alpha = (hover * 110.0) as u8;

    ui.painter().rect_stroke(
        card.rect,
        theme::SURFACE_RADIUS,
        egui::Stroke::new(
            1.5,
            egui::Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), border_alpha),
        ),
        egui::StrokeKind::Outside,
    );

    card.clicked()
}

fn detail_field(ui: &mut egui::Ui, title: &str, value: &str) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(title).size(12.0).color(MUTED));
        ui.label(egui::RichText::new(value).color(TEXT));
    });
}

fn disk_icon(ui: &mut egui::Ui, removable: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(52.0, 52.0), egui::Sense::hover());

    let painter = ui.painter();

    // Фон иконки
    painter.rect_filled(rect, 14.0, ACCENT);

    let center = rect.center();

    if removable {
        // USB-накопитель
        painter.line_segment(
            [
                egui::pos2(center.x, center.y + 13.0),
                egui::pos2(center.x, center.y - 7.0),
            ],
            egui::Stroke::new(2.4, WHITE),
        );

        painter.line_segment(
            [
                egui::pos2(center.x, center.y - 7.0),
                egui::pos2(center.x - 8.0, center.y - 14.0),
            ],
            egui::Stroke::new(2.4, WHITE),
        );

        painter.line_segment(
            [
                egui::pos2(center.x, center.y - 7.0),
                egui::pos2(center.x + 8.0, center.y - 14.0),
            ],
            egui::Stroke::new(2.4, WHITE),
        );

        painter.circle_filled(egui::pos2(center.x, center.y + 13.0), 3.0, WHITE);
    } else {
        // Геометрическая иконка диска
        let body = egui::Rect::from_center_size(center, egui::vec2(30.0, 25.0));

        painter.rect_stroke(
            body,
            5.0,
            egui::Stroke::new(2.0, WHITE),
            egui::StrokeKind::Inside,
        );

        painter.line_segment(
            [
                egui::pos2(body.left() + 5.0, body.bottom() - 7.0),
                egui::pos2(body.right() - 5.0, body.bottom() - 7.0),
            ],
            egui::Stroke::new(2.0, WHITE),
        );

        painter.circle_filled(
            egui::pos2(body.right() - 7.0, body.bottom() - 3.0),
            1.8,
            WHITE,
        );
    }
}
