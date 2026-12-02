use std::time::{Duration, SystemTime};

use eframe::egui;

use crate::disks::DiskInfo;
use crate::duplicates::{DuplicateProgress, DuplicateReport, DuplicateScanPhase};
use crate::files::FileCategory;
use crate::format::format_size;
use crate::i18n::{self, Language};
use crate::search::filters::SearchMode;
use crate::storage::{LargeFile, StorageAnalysis};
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

pub struct SearchPreset {
    pub query: String,
    pub mode: SearchMode,
}

pub enum StorageIntelligenceAction {
    Analyze,
    FindDuplicates,
    CancelDuplicateScan,
    Search(SearchPreset),
    OpenDuplicateFolder(std::path::PathBuf),
}

pub fn show(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    analysis: Option<&StorageAnalysis>,
    scanning: bool,
    error: Option<&str>,
    duplicate_scanning: bool,
    duplicate_progress: &DuplicateProgress,
    duplicate_report: Option<&DuplicateReport>,
    duplicate_error: Option<&str>,
    duplicate_cancel_requested: bool,
    language: Language,
) -> Option<StorageIntelligenceAction> {
    let mut analyze = false;
    let mut find_duplicates = false;
    let mut cancel_duplicate_scan = false;
    let mut search_preset = None;
    let mut open_duplicate_folder = None;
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
                            "Space map, file types, largest files, and folders",
                            "Карта места, типы файлов, крупные файлы и папки",
                        ))
                        .size(theme::META_TEXT_SIZE)
                        .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if duplicate_scanning {
                        let label = if duplicate_cancel_requested {
                            i18n::text(language, "Cancelling…", "Отмена…")
                        } else {
                            i18n::text(language, "Cancel scan", "Отменить сканирование")
                        };
                        cancel_duplicate_scan = ui
                            .add_enabled(
                                !duplicate_cancel_requested,
                                egui::Button::new(label),
                            )
                            .clicked();
                    } else {
                        find_duplicates = ui
                            .add_enabled(
                                !scanning && !disks.is_empty(),
                                egui::Button::new(i18n::text(
                                    language,
                                    "Find duplicates",
                                    "Найти дубликаты",
                                )),
                            )
                            .clicked();
                    }
                    let button_label = if scanning {
                        i18n::text(language, "Analyzing…", "Анализ…")
                    } else {
                        i18n::text(language, "Analyze storage", "Анализировать")
                    };
                    analyze = ui
                        .add_enabled(
                            !scanning && !duplicate_scanning && !disks.is_empty(),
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
                    if analysis.file_count > 0
                        && analysis.extensions.is_empty()
                        && analysis.largest_files.is_empty()
                    {
                        theme::notice(
                            ui,
                            i18n::text(
                                language,
                                "Re-analyze storage to see file types and largest files.",
                                "Повторите анализ, чтобы увидеть типы файлов и самые большие файлы.",
                            ),
                            WARNING,
                        );
                    } else {
                        search_preset = extension_breakdown(ui, analysis, language);
                        ui.add_space(16.0);
                        let file_search = largest_files(ui, analysis, language);
                        if search_preset.is_none() {
                            search_preset = file_search;
                        }
                    }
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
                            "Run an analysis to see file types, largest files, and folders.",
                            "Запустите анализ, чтобы увидеть типы файлов, крупные файлы и папки.",
                        ),
                        MUTED,
                    );
                }
            }
            ui.add_space(16.0);
            open_duplicate_folder = duplicate_scan_panel(
                ui,
                duplicate_scanning,
                duplicate_progress,
                duplicate_report,
                duplicate_error,
                duplicate_cancel_requested,
                language,
            );
        });
    if analyze {
        Some(StorageIntelligenceAction::Analyze)
    } else if find_duplicates {
        Some(StorageIntelligenceAction::FindDuplicates)
    } else if cancel_duplicate_scan {
        Some(StorageIntelligenceAction::CancelDuplicateScan)
    } else if let Some(path) = open_duplicate_folder {
        Some(StorageIntelligenceAction::OpenDuplicateFolder(path))
    } else {
        search_preset.map(StorageIntelligenceAction::Search)
    }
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

fn extension_breakdown(
    ui: &mut egui::Ui,
    analysis: &StorageAnalysis,
    language: Language,
) -> Option<SearchPreset> {
    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Top file types by space",
            "Типы файлов с наибольшим объёмом",
        ))
        .size(theme::META_TEXT_SIZE)
        .strong()
        .color(MUTED),
    );
    ui.add_space(5.0);
    if analysis.extensions.is_empty() {
        theme::notice(
            ui,
            i18n::text(language, "No file types found.", "Типы файлов не найдены."),
            MUTED,
        );
        return None;
    }

    let mut search_preset = None;
    for usage in analysis.extensions.iter().take(8) {
        let share = if analysis.total_bytes == 0 {
            0.0
        } else {
            usage.bytes as f64 / analysis.total_bytes as f64
        };
        ui.horizontal(|ui| {
            if let Some(extension) = &usage.extension {
                if ui
                    .small_button(format!(".{extension}"))
                    .on_hover_text(i18n::text(
                        language,
                        "Search for this file type",
                        "Искать файлы этого типа",
                    ))
                    .clicked()
                {
                    search_preset = Some(SearchPreset {
                        query: extension.clone(),
                        mode: SearchMode::Extension,
                    });
                }
            } else {
                ui.label(
                    egui::RichText::new(i18n::text(language, "No extension", "Без расширения"))
                        .color(TEXT),
                );
            }
            ui.label(
                egui::RichText::new(format!(
                    "{} {}",
                    usage.file_count,
                    i18n::text(language, "files", "файлов")
                ))
                .size(10.0)
                .color(MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {:.0}%",
                        format_size(usage.bytes),
                        share * 100.0
                    ))
                    .strong()
                    .color(ACCENT),
                );
            });
        });
        ui.add(
            egui::ProgressBar::new((share as f32).clamp(0.0, 1.0))
                .desired_height(4.0)
                .fill(ACCENT),
        );
        ui.add_space(5.0);
    }
    search_preset
}

fn largest_files(
    ui: &mut egui::Ui,
    analysis: &StorageAnalysis,
    language: Language,
) -> Option<SearchPreset> {
    ui.label(
        egui::RichText::new(i18n::text(language, "Largest files", "Самые большие файлы"))
            .size(theme::META_TEXT_SIZE)
            .strong()
            .color(MUTED),
    );
    ui.add_space(5.0);
    if analysis.largest_files.is_empty() {
        theme::notice(
            ui,
            i18n::text(language, "No files found.", "Файлы не найдены."),
            MUTED,
        );
        return None;
    }

    let mut search_preset = None;
    for file in &analysis.largest_files {
        largest_file_row(ui, file, &mut search_preset);
    }
    search_preset
}

fn largest_file_row(ui: &mut egui::Ui, file: &LargeFile, search_preset: &mut Option<SearchPreset>) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            let name = file
                .path
                .file_name()
                .unwrap_or_else(|| file.path.as_os_str())
                .to_string_lossy()
                .into_owned();
            if ui
                .link(&name)
                .on_hover_text(file.path.display().to_string())
                .clicked()
            {
                *search_preset = Some(SearchPreset {
                    query: name,
                    mode: SearchMode::Name,
                });
            }
            if let Some(parent) = file.path.parent() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(parent.display().to_string())
                            .size(10.0)
                            .color(MUTED),
                    )
                    .truncate(),
                )
                .on_hover_text(parent.display().to_string());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format_size(file.bytes))
                    .strong()
                    .color(ACCENT),
            );
        });
    });
}

fn duplicate_scan_panel(
    ui: &mut egui::Ui,
    scanning: bool,
    progress: &DuplicateProgress,
    report: Option<&DuplicateReport>,
    error: Option<&str>,
    cancel_requested: bool,
    language: Language,
) -> Option<std::path::PathBuf> {
    ui.label(
        egui::RichText::new(i18n::text(language, "Identical files", "Одинаковые файлы"))
            .size(theme::META_TEXT_SIZE)
            .strong()
            .color(MUTED),
    );
    ui.add_space(5.0);

    if let Some(error) = error {
        theme::notice(
            ui,
            &format!(
                "{}: {error}",
                i18n::text(language, "Duplicate scan error", "Ошибка поиска дубликатов")
            ),
            CRITICAL,
        );
        ui.add_space(6.0);
    }

    if scanning {
        let message = if cancel_requested {
            i18n::text(
                language,
                "Cancelling duplicate scan…",
                "Отмена поиска дубликатов…",
            )
            .to_string()
        } else {
            match progress.phase {
                DuplicateScanPhase::Counting => format!(
                    "{}: {}",
                    i18n::text(
                        language,
                        "Finding same-size candidates",
                        "Поиск файлов одного размера"
                    ),
                    progress.visited_files
                ),
                DuplicateScanPhase::Comparing => format!(
                    "{}: {} / {}",
                    i18n::text(
                        language,
                        "Checking candidate files",
                        "Проверка файлов-кандидатов"
                    ),
                    progress.checked_candidate_files,
                    progress.candidate_files
                ),
            }
        };
        theme::loading_notice(ui, &message);
        return None;
    }

    let Some(report) = report else {
        theme::notice(
            ui,
            i18n::text(
                language,
                "Run a duplicate scan to find identical files.",
                "Запустите поиск, чтобы найти одинаковые файлы.",
            ),
            MUTED,
        );
        return None;
    };

    if report.cancelled {
        theme::notice(
            ui,
            i18n::text(
                language,
                "Scan cancelled; displayed matches may be incomplete.",
                "Сканирование отменено; список совпадений может быть неполным.",
            ),
            WARNING,
        );
        ui.add_space(6.0);
    }
    if report.truncated {
        theme::notice(
            ui,
            i18n::text(
                language,
                "Candidate limit reached; results may be incomplete.",
                "Достигнут лимит файлов-кандидатов; результаты могут быть неполными.",
            ),
            WARNING,
        );
        ui.add_space(6.0);
    }
    if report.read_errors > 0 {
        theme::notice(
            ui,
            &format!(
                "{}: {}",
                i18n::text(language, "Read errors", "Ошибок чтения"),
                report.read_errors
            ),
            WARNING,
        );
        ui.add_space(6.0);
    }

    if report.groups.is_empty() {
        theme::notice(
            ui,
            i18n::text(
                language,
                "No identical files found.",
                "Одинаковые файлы не найдены.",
            ),
            MUTED,
        );
        return None;
    }

    ui.horizontal_wrapped(|ui| {
        metric(
            ui,
            i18n::text(language, "Duplicate groups", "Группы дубликатов"),
            report.groups.len().to_string(),
        );
        ui.add_space(18.0);
        metric(
            ui,
            i18n::text(language, "Duplicate files", "Файлы-дубликаты"),
            report.duplicate_file_count().to_string(),
        );
        ui.add_space(18.0);
        metric(
            ui,
            i18n::text(language, "Potential space", "Возможная экономия"),
            format_size(report.reclaimable_bytes()),
        );
    });
    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Estimate assumes separate copies; hard links aren't distinguished. No files are changed.",
            "Оценка предполагает отдельные копии; жёсткие ссылки не различаются. Файлы не изменяются.",
        ))
        .size(10.0)
        .color(MUTED),
    );
    ui.add_space(8.0);

    let visible_groups = report.groups.len().min(8);
    let mut open_folder = None;
    for (index, group) in report.groups.iter().take(visible_groups).enumerate() {
        let title = format!(
            "{} · {} each · {}",
            group.files.len(),
            format_size(group.size),
            format_size(group.reclaimable_bytes())
        );
        ui.collapsing(title, |ui| {
            for path in &group.files {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(path.display().to_string()).color(TEXT),
                        )
                        .truncate(),
                    )
                    .on_hover_text(path.display().to_string());
                    let folder = path
                        .parent()
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or_else(|| path.clone());
                    if ui
                        .small_button(i18n::text(language, "Open folder", "Открыть папку"))
                        .clicked()
                    {
                        open_folder = Some(folder);
                    }
                });
            }
        });
        if index + 1 < visible_groups {
            ui.add_space(3.0);
        }
    }
    if report.groups.len() > visible_groups {
        ui.label(
            egui::RichText::new(format!(
                "{}: {}",
                i18n::text(language, "More duplicate groups", "Других групп дубликатов"),
                report.groups.len() - visible_groups
            ))
            .size(10.0)
            .color(MUTED),
        );
    }
    open_folder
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
