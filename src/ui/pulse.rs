use std::collections::BTreeMap;

use eframe::egui;

use crate::format::format_size;
use crate::i18n::{self, Language};
use crate::storage::{AnalysisSnapshot, PulseHistory};
use crate::theme::{self, ACCENT, BACKGROUND, CRITICAL, MUTED, SUCCESS, TEXT};
use crate::ui::storage_intelligence;

const DAY_SECONDS: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Period {
    #[default]
    Day,
    Week,
    Month,
}

impl Period {
    fn seconds(self) -> i64 {
        match self {
            Self::Day => DAY_SECONDS,
            Self::Week => 7 * DAY_SECONDS,
            Self::Month => 30 * DAY_SECONDS,
        }
    }

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Day => i18n::text(language, "24 hours", "24 часа"),
            Self::Week => i18n::text(language, "7 days", "7 дней"),
            Self::Month => i18n::text(language, "30 days", "30 дней"),
        }
    }
}

#[derive(Default)]
pub struct PulseViewState {
    period: Period,
    selected_drive: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PulseIndicator {
    Rapid,
    Increasing,
    Stable,
    Decreasing,
}

struct DriveTrend {
    current_used: u64,
    current_free: u64,
    change: i128,
    change_per_day: f64,
    indicator: PulseIndicator,
}

struct ChartSeries {
    label: String,
    color: egui::Color32,
    values: Vec<(i64, f64)>,
}

pub fn show(
    ui: &mut egui::Ui,
    history: Option<&PulseHistory>,
    state: &mut PulseViewState,
    loading: bool,
    error: Option<&str>,
    language: Language,
) {
    theme::surface_frame(egui::Margin::same(18)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Storage Pulse", "Пульс хранилища"))
                        .size(theme::SECTION_TITLE_SIZE)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Space usage and growth over time",
                        "Использование и рост занятого места",
                    ))
                    .size(theme::META_TEXT_SIZE)
                    .color(MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for period in [Period::Month, Period::Week, Period::Day] {
                    if ui
                        .selectable_label(state.period == period, period.label(language))
                        .clicked()
                    {
                        state.period = period;
                    }
                }
            });
        });

        ui.add_space(14.0);
        if let Some(error) = error {
            theme::notice(
                ui,
                &format!(
                    "{}: {error}",
                    i18n::text(language, "History unavailable", "История недоступна")
                ),
                CRITICAL,
            );
            ui.add_space(8.0);
        }

        if loading {
            theme::loading_notice(
                ui,
                i18n::text(
                    language,
                    "Refreshing storage history…",
                    "Обновление истории накопителей…",
                ),
            );
        }

        let Some(history) = history else {
            if !loading && error.is_none() {
                theme::notice(
                    ui,
                    i18n::text(
                        language,
                        "Storage history will appear after the first background update.",
                        "История появится после первого фонового обновления.",
                    ),
                    MUTED,
                );
            }
            return;
        };

        let now = chrono::Utc::now().timestamp();
        let since = now - state.period.seconds();
        let drives: Vec<_> = history
            .drives
            .iter()
            .filter(|drive| drive.samples.iter().any(|sample| sample.captured_at >= since))
            .collect();
        if state
            .selected_drive
            .as_ref()
            .is_none_or(|selected| !drives.iter().any(|drive| drive.mount_point == *selected))
        {
            state.selected_drive = drives.first().map(|drive| drive.mount_point.clone());
        }

        if drives.is_empty() {
            theme::notice(
                ui,
                i18n::text(
                    language,
                    "No drive snapshots in this period yet. Snapshots are collected in the background.",
                    "За этот период снимков дисков пока нет. Снимки собираются в фоне.",
                ),
                MUTED,
            );
        } else {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Drive", "Диск"))
                        .size(11.0)
                        .color(MUTED),
                );
                egui::ComboBox::from_id_salt("pulse_drive")
                    .selected_text(state.selected_drive.as_deref().unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for drive in &drives {
                            ui.selectable_value(
                                &mut state.selected_drive,
                                Some(drive.mount_point.clone()),
                                &drive.mount_point,
                            );
                        }
                    });
            });
            ui.add_space(8.0);
            if let Some(drive) = drives
                .iter()
                .find(|drive| Some(&drive.mount_point) == state.selected_drive.as_ref())
            {
                let samples: Vec<_> = drive
                    .samples
                    .iter()
                    .filter(|sample| sample.captured_at >= since && sample.captured_at <= now)
                    .collect();
                show_drive_history(ui, &samples, language);
            }
        }

        ui.add_space(16.0);
        show_analysis_history(ui, history, since, now, language);
    });
}

fn show_drive_history(
    ui: &mut egui::Ui,
    samples: &[&crate::storage::DriveSample],
    language: Language,
) {
    let trend = samples
        .first()
        .zip(samples.last())
        .and_then(|(first, last)| calculate_trend(first, last));
    if let Some(trend) = &trend {
        ui.horizontal_wrapped(|ui| {
            metric(
                ui,
                i18n::text(language, "Used now", "Занято"),
                format_size(trend.current_used),
            );
            ui.add_space(18.0);
            metric(
                ui,
                i18n::text(language, "Free now", "Свободно"),
                format_size(trend.current_free),
            );
            ui.add_space(18.0);
            metric(
                ui,
                i18n::text(language, "Change / day", "Изменение / день"),
                format_signed_size(trend.change_per_day),
            );
            ui.add_space(18.0);
            let (label, color) = indicator_text(trend.indicator, language);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Status", "Состояние"))
                        .size(theme::META_TEXT_SIZE)
                        .color(MUTED),
                );
                ui.label(egui::RichText::new(label).strong().color(color));
            });
        });
        ui.add_space(5.0);
        ui.label(
            egui::RichText::new(format!(
                "{}: {}",
                i18n::text(language, "Change in period", "Изменение за период"),
                format_signed_size(trend.change as f64)
            ))
            .size(theme::META_TEXT_SIZE)
            .color(MUTED),
        );
    } else {
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "A second snapshot is needed to calculate change and fill rate.",
                "Для расчёта изменения и скорости заполнения нужен второй снимок.",
            ))
            .color(MUTED),
        );
    }

    ui.add_space(8.0);
    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Drive usage over time",
            "Использование диска во времени",
        ))
        .size(theme::META_TEXT_SIZE)
        .strong()
        .color(MUTED),
    );
    let series = drive_series(samples, language);
    draw_chart(
        ui,
        &series,
        100.0,
        i18n::text(language, "% of capacity", "% ёмкости"),
        language,
    );
}

fn calculate_trend(
    first: &crate::storage::DriveSample,
    last: &crate::storage::DriveSample,
) -> Option<DriveTrend> {
    let elapsed = last.captured_at - first.captured_at;
    if elapsed <= 0 {
        return None;
    }
    let first_used = first.total_bytes.saturating_sub(first.available_bytes);
    let current_used = last.total_bytes.saturating_sub(last.available_bytes);
    let change = current_used as i128 - first_used as i128;
    let change_per_day = change as f64 * DAY_SECONDS as f64 / elapsed as f64;
    let capacity = last.total_bytes as f64;
    let rapid_threshold = (capacity * 0.02).max((1024_u64.pow(3)) as f64);
    let increasing_threshold = (capacity * 0.001).max((16 * 1024_u64.pow(2)) as f64);
    let indicator = if change_per_day >= rapid_threshold {
        PulseIndicator::Rapid
    } else if change_per_day > increasing_threshold {
        PulseIndicator::Increasing
    } else if change_per_day < -increasing_threshold {
        PulseIndicator::Decreasing
    } else {
        PulseIndicator::Stable
    };

    Some(DriveTrend {
        current_used,
        current_free: last.available_bytes,
        change,
        change_per_day,
        indicator,
    })
}

fn drive_series(samples: &[&crate::storage::DriveSample], language: Language) -> Vec<ChartSeries> {
    let used = samples
        .iter()
        .map(|sample| {
            (
                sample.captured_at,
                percent(
                    sample.total_bytes.saturating_sub(sample.available_bytes),
                    sample.total_bytes,
                ),
            )
        })
        .collect();
    let free = samples
        .iter()
        .map(|sample| {
            (
                sample.captured_at,
                percent(sample.available_bytes, sample.total_bytes),
            )
        })
        .collect();
    vec![
        ChartSeries {
            label: i18n::text(language, "Used", "Занято").to_string(),
            color: ACCENT,
            values: used,
        },
        ChartSeries {
            label: i18n::text(language, "Free", "Свободно").to_string(),
            color: SUCCESS,
            values: free,
        },
    ]
}

fn percent(value: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (value as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
    }
}

fn show_analysis_history(
    ui: &mut egui::Ui,
    history: &PulseHistory,
    since: i64,
    now: i64,
    language: Language,
) {
    let analyses: Vec<_> = history
        .analyses
        .iter()
        .filter(|snapshot| snapshot.completed_at >= since && snapshot.completed_at <= now)
        .collect();
    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Category and folder growth",
            "Рост категорий и папок",
        ))
        .size(10.0)
        .strong()
        .color(MUTED),
    );
    ui.add_space(8.0);
    if analyses.len() < 2 {
        theme::notice(
            ui,
            i18n::text(
                language,
                "Run storage analysis at least twice in this period to compare file categories and folders.",
                "Запустите анализ хранилища минимум дважды за этот период, чтобы сравнить категории и папки.",
            ),
            MUTED,
        );
        return;
    }

    let mut category_series = Vec::new();
    for category in &analyses[0].categories {
        let values = analyses
            .iter()
            .filter_map(|snapshot| {
                snapshot
                    .categories
                    .iter()
                    .find(|usage| usage.category == category.category)
                    .map(|usage| {
                        (
                            snapshot.completed_at,
                            usage.bytes as f64 / 1024.0_f64.powi(3),
                        )
                    })
            })
            .collect::<Vec<_>>();
        let change = values
            .first()
            .zip(values.last())
            .map(|(first, last)| last.1 - first.1)
            .unwrap_or_default();
        let (english, russian) = storage_intelligence::category_label(category.category);
        category_series.push(ChartSeries {
            label: format!(
                "{} ({:+.1} GB)",
                i18n::text(language, english, russian),
                change
            ),
            color: storage_intelligence::category_color(category.category),
            values,
        });
    }
    let max_value = category_series
        .iter()
        .flat_map(|series| series.values.iter().map(|point| point.1))
        .fold(0.0_f64, f64::max)
        .max(1.0);
    draw_chart(ui, &category_series, max_value, "GB", language);
    ui.add_space(12.0);
    show_folder_growth(ui, &analyses, language);
}

fn show_folder_growth(ui: &mut egui::Ui, analyses: &[&AnalysisSnapshot], language: Language) {
    let growth = growing_folders(analyses);

    ui.label(
        egui::RichText::new(i18n::text(
            language,
            "Fastest-growing folders",
            "Быстрорастущие папки",
        ))
        .size(10.0)
        .strong()
        .color(MUTED),
    );
    ui.add_space(4.0);
    if growth.is_empty() {
        theme::notice(
            ui,
            i18n::text(
                language,
                "No growth among folders present in both analyses.",
                "Рост папок, присутствующих в обоих анализах, не обнаружен.",
            ),
            MUTED,
        );
        return;
    }
    for (folder, change) in growth {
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
                    egui::RichText::new(format!("+{}", format_size(change as u64)))
                        .strong()
                        .color(ACCENT),
                );
            });
        });
    }
}

fn growing_folders<'a>(
    analyses: &[&'a AnalysisSnapshot],
) -> Vec<(&'a crate::storage::LargeFolder, i128)> {
    let Some((first, last)) = analyses.first().zip(analyses.last()) else {
        return Vec::new();
    };
    let initial: BTreeMap<_, _> = first
        .folders
        .iter()
        .map(|folder| (folder.path.as_path(), folder.bytes))
        .collect();
    let mut growth: Vec<_> = last
        .folders
        .iter()
        .filter_map(|folder| {
            let old_size = initial.get(folder.path.as_path())?;
            let change = folder.bytes as i128 - *old_size as i128;
            (change > 0).then_some((folder, change))
        })
        .collect();
    growth.sort_by_key(|(_, change)| std::cmp::Reverse(*change));
    growth.truncate(5);
    growth
}

fn draw_chart(
    ui: &mut egui::Ui,
    series: &[ChartSeries],
    maximum: f64,
    unit: &str,
    language: Language,
) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 160.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, theme::CONTROL_RADIUS, BACKGROUND);
    let left_gutter = if width < 360.0 { 32.0 } else { 42.0 };
    let plot = rect.shrink2(egui::vec2(left_gutter, 20.0));
    let maximum = maximum.max(1.0);

    for division in 0..=4 {
        let y = plot.bottom() - plot.height() * division as f32 / 4.0;
        let tick_value = maximum * division as f64 / 4.0;
        let tick_label = if maximum < 10.0 {
            format!("{tick_value:.1}")
        } else {
            format!("{tick_value:.0}")
        };
        ui.painter().line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            egui::Stroke::new(1.0, theme::BORDER),
        );
        ui.painter().text(
            egui::pos2(rect.left() + 2.0, y),
            egui::Align2::LEFT_CENTER,
            tick_label,
            egui::FontId::proportional(9.0),
            MUTED,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 2.0, rect.top() + 2.0),
        egui::Align2::LEFT_TOP,
        unit,
        egui::FontId::proportional(9.0),
        MUTED,
    );
    ui.painter().text(
        egui::pos2(plot.left(), rect.bottom() - 2.0),
        egui::Align2::LEFT_BOTTOM,
        i18n::text(language, "Older", "Ранее"),
        egui::FontId::proportional(9.0),
        MUTED,
    );
    ui.painter().text(
        egui::pos2(plot.right(), rect.bottom() - 2.0),
        egui::Align2::RIGHT_BOTTOM,
        i18n::text(language, "Now", "Сейчас"),
        egui::FontId::proportional(9.0),
        MUTED,
    );

    let start = series
        .iter()
        .flat_map(|line| line.values.first().map(|point| point.0))
        .min()
        .unwrap_or_default();
    let end = series
        .iter()
        .flat_map(|line| line.values.last().map(|point| point.0))
        .max()
        .unwrap_or(start);
    for line in series {
        let points: Vec<_> = line
            .values
            .iter()
            .map(|(timestamp, value)| {
                let x_ratio = if end > start {
                    (*timestamp - start) as f32 / (end - start) as f32
                } else {
                    0.5
                };
                let y_ratio = (*value / maximum).clamp(0.0, 1.0) as f32;
                egui::pos2(
                    plot.left() + plot.width() * x_ratio,
                    plot.bottom() - plot.height() * y_ratio,
                )
            })
            .collect();
        for pair in points.windows(2) {
            ui.painter()
                .line_segment([pair[0], pair[1]], egui::Stroke::new(2.0, line.color));
        }
        if points.len() == 1 {
            ui.painter().circle_filled(points[0], 3.0, line.color);
        }
    }

    ui.horizontal_wrapped(|ui| {
        for line in series {
            ui.horizontal(|ui| {
                let (marker, _) =
                    ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(marker.center(), 4.0, line.color);
                ui.label(egui::RichText::new(&line.label).size(10.0).color(TEXT));
            });
        }
    });
}

fn metric(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(10.0).color(MUTED));
        ui.label(egui::RichText::new(value).strong().color(TEXT));
    });
}

fn format_signed_size(value: f64) -> String {
    let sign = if value > 0.0 {
        "+"
    } else if value < 0.0 {
        "−"
    } else {
        ""
    };
    format!("{sign}{}", format_size(value.abs() as u64))
}

fn indicator_text(indicator: PulseIndicator, language: Language) -> (&'static str, egui::Color32) {
    match indicator {
        PulseIndicator::Rapid => (
            i18n::text(language, "Filling rapidly", "Быстро заполняется"),
            ACCENT,
        ),
        PulseIndicator::Increasing => (
            i18n::text(language, "Usage increasing", "Использование растёт"),
            egui::Color32::from_rgb(221, 130, 77),
        ),
        PulseIndicator::Stable => (i18n::text(language, "Stable", "Стабильно"), SUCCESS),
        PulseIndicator::Decreasing => (
            i18n::text(language, "Usage decreasing", "Использование снижается"),
            egui::Color32::from_rgb(92, 139, 134),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DriveSample;

    #[test]
    fn classifies_usage_rate_from_snapshot_delta() {
        let first = DriveSample {
            captured_at: 1_000,
            total_bytes: 100 * 1024_u64.pow(3),
            available_bytes: 80 * 1024_u64.pow(3),
        };
        let last = DriveSample {
            captured_at: first.captured_at + DAY_SECONDS,
            total_bytes: first.total_bytes,
            available_bytes: 77 * 1024_u64.pow(3),
        };

        let trend = calculate_trend(&first, &last).unwrap();
        assert_eq!(trend.indicator, PulseIndicator::Rapid);
        assert_eq!(trend.change, 3 * 1024_i128.pow(3));
    }

    #[test]
    fn ignores_duplicate_or_reversed_timestamps() {
        let sample = DriveSample {
            captured_at: 1_000,
            total_bytes: 100,
            available_bytes: 40,
        };
        assert!(calculate_trend(&sample, &sample).is_none());
    }

    #[test]
    fn reports_only_positive_growth_for_folders_present_in_both_runs() {
        let earlier = AnalysisSnapshot {
            completed_at: 1,
            categories: Vec::new(),
            folders: vec![
                crate::storage::LargeFolder {
                    path: "T:\\Projects".into(),
                    bytes: 100,
                },
                crate::storage::LargeFolder {
                    path: "T:\\Media".into(),
                    bytes: 200,
                },
            ],
        };
        let later = AnalysisSnapshot {
            completed_at: 2,
            categories: Vec::new(),
            folders: vec![
                crate::storage::LargeFolder {
                    path: "T:\\Projects".into(),
                    bytes: 150,
                },
                crate::storage::LargeFolder {
                    path: "T:\\Media".into(),
                    bytes: 190,
                },
                crate::storage::LargeFolder {
                    path: "T:\\New".into(),
                    bytes: 500,
                },
            ],
        };

        let growth = growing_folders(&[&earlier, &later]);
        assert_eq!(growth.len(), 1);
        assert_eq!(growth[0].0.path, std::path::PathBuf::from("T:\\Projects"));
        assert_eq!(growth[0].1, 50);
    }
}
