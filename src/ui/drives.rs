use std::path::PathBuf;

use eframe::egui;

use crate::disks::DiskInfo;
use crate::i18n::{self, Language};
use crate::theme::{self, ACCENT, CRITICAL, MUTED, TEXT};
use crate::ui::disk_card;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum DriveFilter {
    #[default]
    All,
    Internal,
    Removable,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum DriveSort {
    #[default]
    Name,
    FreeSpace,
    UsedSpace,
}

pub struct DrivesState {
    pub query: String,
    pub filter: DriveFilter,
    pub sort: DriveSort,
}

impl Default for DrivesState {
    fn default() -> Self {
        Self {
            query: String::new(),
            filter: DriveFilter::All,
            sort: DriveSort::Name,
        }
    }
}

pub enum DrivesAction {
    Refresh,
    OpenFolder(PathBuf),
}

pub fn show(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    error: Option<&str>,
    language: Language,
    state: &mut DrivesState,
) -> Option<DrivesAction> {
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.heading(
                    egui::RichText::new(i18n::text(language, "Drives", "Диски"))
                        .size(26.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Manage and explore connected storage.",
                        "Управляйте подключёнными накопителями.",
                    ))
                    .color(MUTED),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(i18n::text(language, "Refresh", "Обновить"))
                    .on_hover_text(i18n::text(
                        language,
                        "Rescan connected drives",
                        "Повторно сканировать диски",
                    ))
                    .clicked()
                {
                    action = Some(DrivesAction::Refresh);
                }
            });
        });

        ui.add_space(18.0);
        storage_summary(ui, disks, language);
        ui.add_space(14.0);

        if let Some(error) = error {
            theme::surface_frame(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.colored_label(
                    CRITICAL,
                    format!(
                        "{}: {error}",
                        i18n::text(language, "Drive scan failed", "Ошибка сканирования дисков")
                    ),
                );
            });
            ui.add_space(14.0);
        }

        theme::surface_frame(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Search", "Поиск"))
                        .size(11.0)
                        .color(MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut state.query)
                        .desired_width(220.0)
                        .hint_text(i18n::text(language, "Drive or file system", "Диск или ФС")),
                );

                ui.add_space(8.0);
                for (label, filter) in [
                    (i18n::text(language, "All", "Все"), DriveFilter::All),
                    (
                        i18n::text(language, "Internal", "Встроенные"),
                        DriveFilter::Internal,
                    ),
                    (
                        i18n::text(language, "Removable", "Съёмные"),
                        DriveFilter::Removable,
                    ),
                ] {
                    let selected = state.filter == filter;
                    if ui.selectable_label(selected, label).clicked() {
                        state.filter = filter;
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("drives_sort")
                        .selected_text(match state.sort {
                            DriveSort::Name => i18n::text(language, "Name", "Имя"),
                            DriveSort::FreeSpace => {
                                i18n::text(language, "Free space", "Свободное место")
                            }
                            DriveSort::UsedSpace => {
                                i18n::text(language, "Used space", "Занятое место")
                            }
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.sort,
                                DriveSort::Name,
                                i18n::text(language, "Name", "Имя"),
                            );
                            ui.selectable_value(
                                &mut state.sort,
                                DriveSort::FreeSpace,
                                i18n::text(language, "Free space", "Свободное место"),
                            );
                            ui.selectable_value(
                                &mut state.sort,
                                DriveSort::UsedSpace,
                                i18n::text(language, "Used space", "Занятое место"),
                            );
                        });
                });
            });
        });

        ui.add_space(14.0);

        let query = state.query.to_lowercase();
        let mut visible: Vec<&DiskInfo> = disks
            .iter()
            .filter(|disk| match state.filter {
                DriveFilter::All => true,
                DriveFilter::Internal => !disk.removable,
                DriveFilter::Removable => disk.removable,
            })
            .filter(|disk| {
                query.is_empty()
                    || disk.title.to_lowercase().contains(&query)
                    || disk.mount_point.to_lowercase().contains(&query)
                    || disk.device_name.to_lowercase().contains(&query)
                    || disk.file_system.to_lowercase().contains(&query)
            })
            .collect();

        match state.sort {
            DriveSort::Name => {
                visible.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            }
            DriveSort::FreeSpace => visible.sort_by(|a, b| b.available.cmp(&a.available)),
            DriveSort::UsedSpace => visible.sort_by(|a, b| {
                let a_used = a.total.saturating_sub(a.available);
                let b_used = b.total.saturating_sub(b.available);
                b_used.cmp(&a_used)
            }),
        }

        if visible.is_empty() {
            theme::surface_frame(egui::Margin::same(20)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    egui::RichText::new(if disks.is_empty() {
                        i18n::text(language, "No drives found.", "Накопители не обнаружены.")
                    } else {
                        i18n::text(
                            language,
                            "No drives match the current filters.",
                            "Ни один накопитель не соответствует фильтрам.",
                        )
                    })
                    .color(MUTED),
                );
            });
        } else {
            disk_grid(ui, &visible, language, &mut action);
        }
    });

    action
}

fn storage_summary(ui: &mut egui::Ui, disks: &[DiskInfo], language: Language) {
    let total: u64 = disks.iter().map(|disk| disk.total).sum();
    let available: u64 = disks.iter().map(|disk| disk.available).sum();
    let used = total.saturating_sub(available);
    let used_ratio = if total > 0 {
        used as f32 / total as f32
    } else {
        0.0
    };

    theme::surface_frame(egui::Margin::same(16)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            disk_card::summary_metric(
                ui,
                i18n::text(language, "DRIVES", "ДИСКИ"),
                disks.len().to_string(),
                TEXT,
                18.0,
            );
            ui.add_space(32.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "TOTAL STORAGE", "ВСЕГО"),
                format!("{:.1} GB", crate::format::format_gb(total)),
                ACCENT,
                18.0,
            );
            ui.add_space(32.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "AVAILABLE", "СВОБОДНО"),
                format!("{:.1} GB", crate::format::format_gb(available)),
                TEXT,
                18.0,
            );
            ui.add_space(32.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "IN USE", "ИСПОЛЬЗУЕТСЯ"),
                format!("{:.0}%", used_ratio * 100.0),
                MUTED,
                18.0,
            );
        });
    });
}

fn disk_grid(
    ui: &mut egui::Ui,
    disks: &[&DiskInfo],
    language: Language,
    action: &mut Option<DrivesAction>,
) {
    if let Some(path) = disk_card::grid(ui, disks, language, "dedicated_disk_cards_grid") {
        *action = Some(DrivesAction::OpenFolder(path));
    }
}
