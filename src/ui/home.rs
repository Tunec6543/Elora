use std::path::PathBuf;

use chrono::Timelike;
use eframe::egui;

use crate::disks::DiskInfo;
use crate::duplicates::{DuplicateProgress, DuplicateReport};
use crate::i18n::{self, Language};
use crate::nav::Place;
use crate::storage::{PulseHistory, StorageAnalysis};
use crate::theme::{
    self, ACCENT, ACCENT_SOFT, BACKGROUND, BORDER, CONTROL_RADIUS, HOVER, MUTED, TEXT, WHITE,
};
use crate::ui::disk_card;
use crate::ui::icons::{self, Icon};
use crate::ui::pulse::{self, PulseViewState};
use crate::ui::storage_intelligence;

/// Действия, которые главная страница запрашивает у приложения.
pub enum HomeAction {
    RefreshDrives,
    AnalyzeStorage,
    FindDuplicates,
    CancelDuplicateScan,
    Search(crate::ui::storage_intelligence::SearchPreset),
    OpenFolder(PathBuf),
}

pub struct StorageState<'a> {
    pub analysis: Option<&'a StorageAnalysis>,
    pub scanning: bool,
    pub error: Option<&'a str>,
    pub duplicate_scanning: bool,
    pub duplicate_progress: &'a DuplicateProgress,
    pub duplicate_report: Option<&'a DuplicateReport>,
    pub duplicate_error: Option<&'a str>,
    pub duplicate_cancel_requested: bool,
    pub pulse_history: Option<&'a PulseHistory>,
    pub pulse_loading: bool,
    pub pulse_error: Option<&'a str>,
    pub pulse_state: &'a mut PulseViewState,
}

/// Главная страница.
pub fn show(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    error: Option<&str>,
    drive_scanning: bool,
    storage: StorageState<'_>,
    places: &[Place],
    language: Language,
) -> Option<HomeAction> {
    let mut action = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        header(ui, disks, drive_scanning, error, language);
        ui.add_space(18.0);

        if let Some(storage_action) = storage_intelligence::show(
            ui,
            disks,
            storage.analysis,
            storage.scanning,
            storage.error,
            storage.duplicate_scanning,
            storage.duplicate_progress,
            storage.duplicate_report,
            storage.duplicate_error,
            storage.duplicate_cancel_requested,
            language,
        ) {
            action = Some(match storage_action {
                storage_intelligence::StorageIntelligenceAction::Analyze => {
                    HomeAction::AnalyzeStorage
                }
                storage_intelligence::StorageIntelligenceAction::FindDuplicates => {
                    HomeAction::FindDuplicates
                }
                storage_intelligence::StorageIntelligenceAction::CancelDuplicateScan => {
                    HomeAction::CancelDuplicateScan
                }
                storage_intelligence::StorageIntelligenceAction::OpenDuplicateFolder(path) => {
                    HomeAction::OpenFolder(path)
                }
                storage_intelligence::StorageIntelligenceAction::Search(preset) => {
                    HomeAction::Search(preset)
                }
            });
        }
        ui.add_space(14.0);

        storage_summary(ui, disks, language);
        ui.add_space(14.0);

        pulse::show(
            ui,
            storage.pulse_history,
            storage.pulse_state,
            storage.pulse_loading,
            storage.pulse_error,
            language,
        );
        ui.add_space(14.0);

        if let Some(path) = quick_access(ui, places, language) {
            action = Some(HomeAction::OpenFolder(path));
        }
        ui.add_space(14.0);

        if let Some(next_action) = drives_panel(ui, disks, error, language) {
            action = Some(next_action);
        }
    });

    action
}

// Заголовок страницы.
fn header(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    drive_scanning: bool,
    error: Option<&str>,
    language: Language,
) {
    let hour = chrono::Local::now().hour();
    let greeting = if hour < 12 {
        i18n::text(language, "Good morning", "Доброе утро")
    } else if hour < 18 {
        i18n::text(language, "Good afternoon", "Добрый день")
    } else {
        i18n::text(language, "Good evening", "Добрый вечер")
    };

    ui.vertical(|ui| {
        ui.heading(
            egui::RichText::new(greeting)
                .size(theme::PAGE_TITLE_SIZE)
                .strong()
                .color(TEXT),
        );
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "Browse, organize, and manage your files.",
                "Просматривайте, упорядочивайте и управляйте файлами.",
            ))
            .color(MUTED),
        );
        ui.add_space(8.0);

        let (status, color) = if drive_scanning {
            (
                i18n::text(language, "Checking connected drives", "Проверка дисков").to_owned(),
                crate::theme::INFO,
            )
        } else if error.is_some() {
            (
                i18n::text(
                    language,
                    "Drive scan needs attention",
                    "Проверьте сканирование дисков",
                )
                .to_owned(),
                crate::theme::CRITICAL,
            )
        } else if disks.is_empty() {
            (
                i18n::text(language, "No drives connected", "Нет подключённых дисков").to_owned(),
                MUTED,
            )
        } else {
            (
                format!(
                    "{}: {}",
                    i18n::text(language, "Connected drives", "Подключено дисков"),
                    disks.len()
                ),
                crate::theme::SUCCESS,
            )
        };
        egui::Frame::new()
            .fill(WHITE)
            .corner_radius(theme::CONTROL_RADIUS)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (indicator, _) =
                        ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter().circle_filled(indicator.center(), 3.5, color);
                    ui.label(egui::RichText::new(status).size(11.0).color(TEXT));
                });
            });
    });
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
    let animated_ratio = ui.ctx().animate_value_with_time(
        ui.make_persistent_id("home_storage_usage"),
        used_ratio,
        0.45,
    );

    theme::surface_frame(egui::Margin::same(16)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            disk_card::summary_metric(
                ui,
                i18n::text(language, "Used", "Занято"),
                format!("{:.1} GB", crate::format::format_gb(used)),
                ACCENT,
                20.0,
            );
            ui.add_space(18.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "Capacity", "Ёмкость"),
                format!("{:.1} GB", crate::format::format_gb(total)),
                TEXT,
                16.0,
            );
            ui.add_space(18.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "Free", "Свободно"),
                format!("{:.1} GB", crate::format::format_gb(available)),
                TEXT,
                16.0,
            );
            ui.add_space(18.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "Filled", "Заполнено"),
                format!("{:.0}%", used_ratio * 100.0),
                MUTED,
                16.0,
            );
            ui.add_space(18.0);
            disk_card::summary_metric(
                ui,
                i18n::text(language, "Drives", "Диски"),
                disks.len().to_string(),
                TEXT,
                16.0,
            );
        });
        ui.add_space(8.0);
        ui.add(
            egui::ProgressBar::new(animated_ratio.clamp(0.0, 1.0))
                .desired_height(7.0)
                .fill(ACCENT),
        );
    });
}

// Панель быстрого доступа к реальным пользовательским папкам.
fn quick_access(
    ui: &mut egui::Ui,
    places: &[Place],
    language: Language,
) -> Option<std::path::PathBuf> {
    let mut opened = None;
    theme::surface_frame(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(i18n::text(language, "Quick access", "Быстрый доступ"))
                    .size(10.0)
                    .strong()
                    .color(MUTED),
            );
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for place in places {
                if let Some(path) = &place.path {
                    let label = match place.label {
                        "Downloads" => i18n::text(language, "Downloads", "Загрузки"),
                        "Documents" => i18n::text(language, "Documents", "Документы"),
                        "Pictures" => i18n::text(language, "Pictures", "Изображения"),
                        label => label,
                    };
                    if place_card(ui, place.icon, label, path.as_path()) {
                        opened = Some(path.clone());
                    }
                }
            }
        });
    });
    opened
}

fn place_card(ui: &mut egui::Ui, icon: Icon, label: &str, path: &std::path::Path) -> bool {
    let enabled = path.is_dir();
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(160.0, 54.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let hover = ui.ctx().animate_bool_with_time(
        response.id.with("quick_place_hover"),
        enabled && response.hovered(),
        crate::theme::SHORT_MOTION,
    );
    let pressed = enabled && response.is_pointer_button_down_on();
    let press_amount = ui.ctx().animate_bool_with_time(
        response.id.with("quick_place_pressed"),
        pressed,
        crate::theme::SHORT_MOTION,
    );
    let card_rect = rect.translate(egui::vec2(0.0, -hover * 2.0 + press_amount));
    let fill = if enabled {
        WHITE.lerp_to_gamma(ACCENT_SOFT, hover)
    } else {
        BACKGROUND
    };
    ui.painter().rect_filled(card_rect, CONTROL_RADIUS, fill);
    ui.painter().rect_stroke(
        card_rect,
        CONTROL_RADIUS,
        egui::Stroke::new(
            1.0,
            if enabled {
                BORDER.lerp_to_gamma(ACCENT, hover * 0.55)
            } else {
                HOVER
            },
        ),
        egui::StrokeKind::Inside,
    );

    let icon_center = egui::pos2(card_rect.left() + 25.0 + hover * 1.5, card_rect.center().y);
    icons::paint(
        ui.painter(),
        egui::Rect::from_center_size(icon_center, egui::vec2(19.0, 19.0)),
        icon,
        if enabled { ACCENT } else { MUTED },
    );
    ui.painter().text(
        egui::pos2(card_rect.left() + 44.0 + hover, card_rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if enabled { TEXT } else { MUTED },
    );
    if enabled {
        icons::paint(
            ui.painter(),
            egui::Rect::from_center_size(
                egui::pos2(card_rect.right() - 13.0 + hover * 2.0, card_rect.center().y),
                egui::vec2(13.0, 13.0),
            ),
            Icon::ArrowRight,
            MUTED.lerp_to_gamma(ACCENT, hover),
        );
    }

    let response = response
        .on_hover_cursor(if enabled {
            egui::CursorIcon::PointingHand
        } else {
            egui::CursorIcon::NotAllowed
        })
        .on_hover_text(path.display().to_string());
    enabled && response.clicked()
}

// Рабочая область с реальными накопителями. Возвращает путь выбранного накопителя.
fn drives_panel(
    ui: &mut egui::Ui,
    disks: &[DiskInfo],
    error: Option<&str>,
    language: Language,
) -> Option<HomeAction> {
    let mut result = None;

    theme::surface_frame(egui::Margin::same(20)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(i18n::text(language, "Your Drives", "Ваши диски"))
                        .size(18.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    egui::RichText::new(i18n::text(
                        language,
                        "Storage overview and available space",
                        "Обзор накопителей и свободного места",
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(i18n::text(language, "Refresh", "Обновить"))
                    .on_hover_text(i18n::text(
                        language,
                        "Scan connected drives",
                        "Сканировать подключённые диски",
                    ))
                    .clicked()
                {
                    result = Some(HomeAction::RefreshDrives);
                }
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}",
                        disks.len(),
                        i18n::text(language, "volumes", "томов")
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
            });
        });
        ui.add_space(18.0);

        if let Some(error) = error {
            theme::notice(
                ui,
                &format!(
                    "{}: {error}",
                    i18n::text(language, "Drive scan failed", "Ошибка сканирования дисков")
                ),
                crate::theme::CRITICAL,
            );
            ui.add_space(8.0);
        }

        if disks.is_empty() && error.is_none() {
            theme::notice(
                ui,
                i18n::text(language, "No drives found.", "Накопители не обнаружены."),
                MUTED,
            );
        } else {
            if let Some(path) = disk_grid(ui, disks, language) {
                result = Some(HomeAction::OpenFolder(path));
            }
        }
    });

    result
}

// Сетка карточек: число колонок зависит от доступной ширины.
fn disk_grid(ui: &mut egui::Ui, disks: &[DiskInfo], language: Language) -> Option<PathBuf> {
    let disks: Vec<_> = disks.iter().collect();
    disk_card::grid(ui, &disks, language, "disk_cards_grid")
}
