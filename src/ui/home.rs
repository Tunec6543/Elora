use std::path::PathBuf;

use eframe::egui;

use crate::disks::DiskInfo;
use crate::theme::{ACCENT, BACKGROUND, MUTED, TEXT, WHITE};
use crate::ui::disk_card;
use crate::ui::icons::{self, Icon};

/// Действия, которые главная страница запрашивает у приложения.
pub enum HomeAction {
    RefreshDrives,
    OpenFolder(PathBuf),
}

/// Главная страница.
pub fn show(ui: &mut egui::Ui, disks: &[DiskInfo], error: Option<&str>) -> Option<HomeAction> {
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        header(ui);
        ui.add_space(18.0);

        last_opened(ui);
        ui.add_space(14.0);

        if quick_access(ui) {
            action = Some(HomeAction::RefreshDrives);
        }
        ui.add_space(14.0);

        if let Some(path) = drives_panel(ui, disks, error) {
            action = Some(HomeAction::OpenFolder(path));
        }
    });

    action
}

// Заголовок страницы.
fn header(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.heading(egui::RichText::new("Good afternoon").color(TEXT));
            ui.label(egui::RichText::new("Your digital space, in one place.").color(MUTED));
        });
    });
}

// Last Opened — пока без фиктивных данных о файлах.
fn last_opened(ui: &mut egui::Ui) {
    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(18.0)
        .inner_margin(18.0)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("Last Opened")
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("Your recent files will appear here")
                            .size(11.0)
                            .color(MUTED),
                    );
                });
            });
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                for index in 0..6 {
                    recent_slot(ui, index);
                }
            });
        });
}

fn recent_slot(ui: &mut egui::Ui, index: usize) {
    egui::Frame::new()
        .fill(BACKGROUND)
        .corner_radius(12.0)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_size(egui::vec2(88.0, 76.0));
            // Фиксированный размер слота: vertical_centered растягивается на всю
            // доступную ширину и выталкивает содержимое за границы окна.
            ui.allocate_ui_with_layout(
                egui::vec2(88.0, 76.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.add_space(7.0);
                    icons::show(ui, Icon::Plus, 20.0, MUTED);
                    ui.label(
                        egui::RichText::new(format!("Slot {}", index + 1))
                            .size(10.0)
                            .color(MUTED),
                    );
                },
            );
        });
}

// Панель быстрых действий. Возвращает true, если нажата кнопка обновления.
fn quick_access(ui: &mut egui::Ui) -> bool {
    let mut refresh_clicked = false;

    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(15.0)
        .inner_margin(egui::Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("QUICK ACCESS")
                        .size(10.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(12.0);
                ui.label(egui::RichText::new("Home").color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh drives").clicked() {
                        refresh_clicked = true;
                    }
                });
            });
        });

    refresh_clicked
}

// Рабочая область с реальными накопителями. Возвращает путь выбранного накопителя.
fn drives_panel(ui: &mut egui::Ui, disks: &[DiskInfo], error: Option<&str>) -> Option<PathBuf> {
    let mut opened = None;

    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(18.0)
        .inner_margin(20.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("Your Drives")
                            .size(18.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        egui::RichText::new("Storage overview and available space")
                            .size(11.0)
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{} volumes", disks.len()))
                            .size(11.0)
                            .color(MUTED),
                    );
                });
            });
            ui.add_space(18.0);

            if let Some(error) = error {
                ui.colored_label(ACCENT, format!("Ошибка сканирования: {error}"));
                ui.add_space(8.0);
            }

            if disks.is_empty() && error.is_none() {
                ui.label(egui::RichText::new("Накопители не обнаружены.").color(MUTED));
            } else {
                opened = disk_grid(ui, disks);
            }
        });

    opened
}

// Сетка карточек: число колонок зависит от доступной ширины.
fn disk_grid(ui: &mut egui::Ui, disks: &[DiskInfo]) -> Option<PathBuf> {
    let mut opened = None;

    let spacing = 16.0;
    let grid_width = ui.available_width().max(1.0);

    // 288 px — минимальная внешняя ширина карточки
    // вместе с внутренними отступами по 24 px.
    let min_outer_card_width = 288.0;
    let columns = (((grid_width + spacing) / (min_outer_card_width + spacing)).floor() as usize)
        .max(1);

    let outer_card_width =
        ((grid_width - spacing * (columns - 1) as f32) / columns as f32).max(190.0);
    let card_width = (outer_card_width - 48.0).clamp(142.0, 420.0);

    egui::Grid::new("disk_cards_grid")
        .num_columns(columns)
        .spacing(egui::vec2(spacing, spacing))
        .show(ui, |ui| {
            for (index, disk) in disks.iter().enumerate() {
                if disk_card::show(ui, disk, card_width) {
                    opened = Some(PathBuf::from(&disk.mount_point));
                }
                if (index + 1) % columns == 0 {
                    ui.end_row();
                }
            }
        });

    opened
}
