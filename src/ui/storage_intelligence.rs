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
    theme::surface_frame(egui::Margin::same(18)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Storage intelligence",
                        "Анализ хранилища",
                    ))
                    .size(18.0)
                    .strong()
                    .color(TEXT),
                );
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Space map, file categories, and the largest folders",
                        "Карта места, категории файлов и самые большие папки",
                    ))
                    .size(11.0)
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
            ui.colored_label(
                CRITICAL,
                format!(
                    "{}: {error}",
                    i18n::text(language, "Storage error", "Ошибка хранилища")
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
            None if scanning => {
                ui.spinner();
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Scanning connected drives in the background…",
                        "Сканирование подключённых дисков в фоне…",
                    ))
                    .color(MUTED),
                );
            }
            None => {
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Run an analysis to see file categories and the largest folders.",
                        "Запустите анализ, чтобы увидеть категории файлов и самые большие папки.",
                    ))
                    .color(MUTED),
                );
            }
        }
    });
    analyze
}

fn drive_map(ui: &mut egui::Ui, disks: &[DiskInfo], language: Language) {
    ui.label(
        egui::RichText::new(i18n::text(language, "DRIVE SPACE MAP", "КАРТА ДИСКОВ"))
            .size(10.0)
            .strong()
            .color(MUTED),
    );
    ui.add_space(8.0);
    if disks.is_empty() {
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "No drives available.",
                "Нет доступных дисков.",
            ))
            .color(MUTED),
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
            ui.label(
                egui::RichText::new(format!("{} · {}", disk.title, disk.mount_point)).color(TEXT),
            );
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
            i18n::text(language, "FILES SCANNED", "ФАЙЛОВ"),
            analysis.file_count.to_string(),
        );
        ui.add_space(24.0);
        metric(
            ui,
            i18n::text(language, "FILE DATA", "ДАННЫЕ"),
            format_size(analysis.total_bytes),
        );
        ui.add_space(24.0);
        metric(
            ui,
            i18n::text(language, "LARGE FOLDERS", "КРУПНЫЕ ПАПКИ"),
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
        egui::RichText::new(i18n::text(language, "FILE CATEGORIES", "КАТЕГОРИИ ФАЙЛОВ"))
            .size(10.0)
            .strong()
            .color(MUTED),
    );

    let available_width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(available_width, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 5.0, ACCENT_SOFT);
    let total = analysis.total_bytes;
    if total > 0 {
        let mut left = rect.left();
        let categories = ordered_categories(analysis);
        for category in &categories {
            if category.bytes == 0 {
                continue;
            }
            let width = rect.width() * (category.bytes as f32 / total as f32);
            let segment = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2((left + width).min(rect.right()), rect.bottom()),
            );
            ui.painter()
                .rect_filled(segment, 0.0, category_color(category.category));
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
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {}",
                        i18n::text(language, english, russian),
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
            "LARGEST FOLDERS",
            "САМЫЕ БОЛЬШИЕ ПАПКИ",
        ))
        .size(10.0)
        .strong()
        .color(MUTED),
    );
    ui.add_space(5.0);
    if analysis.large_folders.is_empty() {
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "No folder data found.",
                "Данные о папках отсутствуют.",
            ))
            .color(MUTED),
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
            ui.label(egui::RichText::new(name).color(TEXT))
                .on_hover_text(folder.path.display().to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format_size(folder.bytes))
                        .strong()
                        .color(ACCENT),
                );
            });
        });
    }
}
