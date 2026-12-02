use std::time::{Duration, SystemTime};

use eframe::egui;

use crate::disks::DiskInfo;
use crate::files::FileCategory;
use crate::format::format_size;
use crate::i18n::{self, Language};
use crate::storage::StorageAnalysis;
use crate::theme::{self, ACCENT, ACCENT_SOFT, CRITICAL, MUTED, TEXT, WARNING};

const CATEGORY_COLORS: [egui::Color32; 7] = [
    egui::Color32::from_rgb(191, 65, 33),
    egui::Color32::from_rgb(221, 130, 77),
    egui::Color32::from_rgb(92, 139, 134),
    egui::Color32::from_rgb(104, 126, 181),
    egui::Color32::from_rgb(157, 121, 171),
    egui::Color32::from_rgb(116, 150, 88),
    egui::Color32::from_rgb(184, 184, 184),
];

pub fn show(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    analysis: Option<&StorageAnalysis>,
    scanning: bool,
    error: Option<&str>,
    language: Language,
) -> bool {
    let mut analyze = false;
    theme::surface_frame(egui::Margin::same(20))
        .stroke(egui::Stroke::new(
            1.0,
            theme::BORDER.lerp_to_gamma(ACCENT, 0.24),
        ))
        .show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Storage intelligence",
                        "Анализ хранилища",
                    ))
                    .size(theme::SECTION_TITLE_SIZE)
                    .strong()
                    .color(TEXT),
                );
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Space map, file categories, and the largest folders",
                        "Карта места, категории файлов и самые большие папки",
                    ))
                    .size(theme::META_TEXT_SIZE)
                    .color(MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button_label = if scanning {
                    i18n::text(language, "Analyzing…", "Анализ…")
                } else {
                    i18n::text(language, "Analyze storage", "Анализировать")
                };
                analyze = ui
                    .add_enabled(
                        !scanning && !disks.is_empty(),
                        egui::Button::new(
                            egui::RichText::new(button_label).color(egui::Color32::WHITE),
                        )
                        .fill(ACCENT)
                        .stroke(egui::Stroke::NONE),
                    )
                    .on_disabled_hover_text(i18n::text(
                        language,
                        "Connect a drive before analyzing storage.",
                        "Подключите диск перед анализом хранилища.",
                    ))
                    .clicked();
            });
        });

        ui.add_space(16.0);
        drive_map(ui, disks, language);
        ui.add_space(18.0);

        if let Some(error) = error {
            theme::notice(
                ui,
                &format!(
                    "{}: {error}",
                    i18n::text(language, "Storage error", "Ошибка хранилища")
                ),
                CRITICAL,
            );
            ui.add_space(8.0);
        }

        if scanning {
            theme::loading_notice(
                ui,
                i18n::text(
                    language,
                    "Analysis running in the background. Previous results remain available.",
                    "Анализ выполняется в фоне. Предыдущие результаты доступны.",
                ),
            );
            ui.add_space(8.0);
        }

        match analysis {
            Some(analysis) => {
                analysis_summary(ui, analysis, language);
                ui.add_space(14.0);
                category_map(ui, analysis, language);
                ui.add_space(16.0);
                largest_folders(ui, analysis, language);
            }
            None if scanning => {}
            None if disks.is_empty() => {
                theme::notice(
                    ui,
                    i18n::text(
                        language,
                        "Connect a drive to run a storage analysis.",
                        "Подключите диск, чтобы запустить анализ хранилища.",
                    ),
                    MUTED,
                );
            }
            None => {
                theme::notice(
                    ui,
                    i18n::text(
                        language,
                        "Run an analysis to see file categories and the largest folders.",
                        "Запустите анализ, чтобы увидеть категории файлов и самые большие папки.",
                    ),
                    MUTED,
                );
            }
        }
    });
    analyze
}

fn drive_map(ui: &mut egui::Ui, disks: &[DiskInfo], language: Language) {
    ui.label(
        egui::RichText::new(i18n::text(language, "Drive space map", "Карта дисков"))
            .size(theme::META_TEXT_SIZE)
            .strong()
            .color(MUTED),
    );
    ui.add_space(8.0);
    if disks.is_empty() {
        theme::notice(
            ui,
            i18n::text(language, "No drives available.", "Нет доступных дисков."),
            MUTED,
        );
        return;
    }

    for disk in disks {
        let used = disk.total.saturating_sub(disk.available);
        let ratio = if disk.total == 0 {
            0.0
        } else {
            used as f32 / disk.total as f32
        };
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{} · {}", disk.title, disk.mount_point))
                        .color(TEXT),
                )
                .truncate(),
            )
            .on_hover_text(&disk.mount_point);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} / {}",
                        format_size(used),
                        format_size(disk.total)
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
            });
        });
        ui.add(
            egui::ProgressBar::new(ratio.clamp(0.0, 1.0))
                .desired_height(9.0)
                .fill(ACCENT),
        );
        ui.add_space(5.0);
    }
}

fn analysis_summary(ui: &mut egui::Ui, analysis: &StorageAnalysis, language: Language) {
    ui.horizontal_wrapped(|ui| {
        metric(
            ui,
            i18n::text(language, "Files scanned", "Файлов"),
            analysis.file_count.to_string(),
        );
        ui.add_space(24.0);
        metric(
            ui,
            i18n::text(language, "File data", "Данные"),
            format_size(analysis.total_bytes),
        );
        ui.add_space(24.0);
        metric(
            ui,
            i18n::text(language, "Large folders", "Крупные папки"),
            analysis.large_folders.len().to_string(),
        );
    });

    let completed =
        SystemTime::UNIX_EPOCH + Duration::from_secs(analysis.completed_at.max(0) as u64);
    let completed = chrono::DateTime::<chrono::Local>::from(completed);
    ui.add_space(5.0);
    ui.label(
        egui::RichText::new(format!(
            "{}: {}",
            i18n::text(language, "Last analyzed", "Последний анализ"),
            completed.format("%d.%m.%Y %H:%M")
        ))
        .size(10.0)
        .color(MUTED),
    );
    if analysis.skipped_directories > 0 {
        ui.label(
            egui::RichText::new(format!(
                "{}: {}",
                i18n::text(
                    language,
                    "Unreadable locations skipped",
                    "Недоступных папок пропущено"
                ),
                analysis.skipped_directories
            ))
            .size(10.0)
            .color(WARNING),
        );
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(10.0).color(MUTED));
        ui.label(egui::RichText::new(value).strong().color(TEXT));
    });
}

fn category_map(ui: &mut egui::Ui, analysis: &StorageAnalysis, language: Language) {
    ui.label(
        egui::RichText::new(i18n::text(language, "File categories", "Категории файлов"))
            .size(theme::META_TEXT_SIZE)
            .strong()
            .color(MUTED),
    );

    if analysis.total_bytes == 0 {
        theme::notice(
            ui,
            i18n::text(
                language,
                "No file data was found in the last analysis.",
                "В последнем анализе данные файлов не найдены.",
            ),
            MUTED,
        );
        return;
    }

    let available_width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(available_width, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 5.0, ACCENT_SOFT);
    let total = analysis.total_bytes;
    if total > 0 {
        let mut left = rect.left();
        let categories = ordered_categories(analysis);
        for (index, category) in categories.iter().enumerate() {
            if category.bytes == 0 {
                continue;
            }
            let ratio = category.bytes as f32 / total as f32;
            let animated_ratio = ui.ctx().animate_value_with_time(
                ui.make_persistent_id(("category_usage", index)),
                ratio,
                theme::SHORT_MOTION,
            );
            let width = rect.width() * animated_ratio;
            let segment = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2((left + width).min(rect.right()), rect.bottom()),
            );
            ui.painter()
                .rect_filled(segment, 2.0, category_color(category.category));
            left += width;
        }
    }

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for category in ordered_categories(analysis) {
            ui.horizontal(|ui| {
                let (marker, _) =
                    ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(marker.center(), 4.0, category_color(category.category));
                let (english, russian) = category_label(category.category);
                let percentage = if total > 0 {
                    category.bytes as f64 / total as f64 * 100.0
                } else {
                    0.0
                };
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {:.0}% · {}",
                        i18n::text(language, english, russian),
                        percentage,
                        format_size(category.bytes)
                    ))
                    .size(10.0)
                    .color(TEXT),
                );
            });
        }
    });
}

fn ordered_categories(analysis: &StorageAnalysis) -> Vec<&crate::storage::CategoryUsage> {
    [
        FileCategory::Document,
        FileCategory::Image,
        FileCategory::Audio,
        FileCategory::Video,
        FileCategory::Archive,
        FileCategory::Code,
        FileCategory::Other,
    ]
    .iter()
    .filter_map(|category| {
        analysis
            .categories
            .iter()
            .find(|usage| usage.category == *category)
    })
    .collect()
}

pub fn category_label(category: FileCategory) -> (&'static str, &'static str) {
    match category {
        FileCategory::Document => ("Documents", "Документы"),
        FileCategory::Image => ("Images", "Изображения"),
        FileCategory::Audio => ("Audio", "Аудио"),
        FileCategory::Video => ("Video", "Видео"),
        FileCategory::Archive => ("Archives", "Архивы"),
        FileCategory::Code => ("Code", "Код"),
        FileCategory::Other => ("Other", "Другое"),
    }
}

pub fn category_color(category: FileCategory) -> egui::Color32 {
    let index = match category {
        FileCategory::Document => 0,
        FileCategory::Image => 1,
        FileCategory::Audio => 2,
        FileCategory::Video => 3,
        FileCategory::Archive => 4,
        FileCategory::Code => 5,
        FileCategory::Other => 6,
    };
    CATEGORY_COLORS[index]
}

fn largest_folders(ui: &mut egui::Ui, analysis: &StorageAnalysis, language: Language) {
    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Largest folders",
            "Самые большие папки",
        ))
        .size(theme::META_TEXT_SIZE)
        .strong()
        .color(MUTED),
    );
    ui.add_space(5.0);
    if analysis.large_folders.is_empty() {
        theme::notice(
            ui,
            i18n::text(
                language,
                "No folder data found.",
                "Данные о папках отсутствуют.",
            ),
            MUTED,
        );
        return;
    }

    for folder in &analysis.large_folders {
        ui.horizontal(|ui| {
            let name = folder
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_else(|| folder.path.to_str().unwrap_or_default());
            ui.add(egui::Label::new(egui::RichText::new(name).color(TEXT)).truncate())
                .on_hover_text(folder.path.display().to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format_size(folder.bytes))
                        .strong()
                        .color(ACCENT),
                );
            });
        });
        let ratio = if analysis.total_bytes == 0 {
            0.0
        } else {
            folder.bytes as f32 / analysis.total_bytes as f32
        };
        ui.add(
            egui::ProgressBar::new(ratio.clamp(0.0, 1.0))
                .desired_height(4.0)
                .fill(ACCENT),
        );
        ui.add_space(5.0);
    }
}
