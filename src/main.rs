mod app;
mod browser;
mod disks;
mod files;
mod format;
mod i18n;
mod nav;
mod preferences;
mod storage;
mod theme;
mod ui;

use app::EloraApp;
use eframe::egui;
use theme::{ACCENT, ACCENT_SOFT, BACKGROUND, BORDER, HOVER, WHITE};

fn main() -> eframe::Result {
    std::panic::set_hook(Box::new(|panic| {
        let message = if let Some(location) = panic.location() {
            format!(
                "Elora panic at {}:{}: {}",
                location.file(),
                location.line(),
                panic
            )
        } else {
            format!("Elora panic: {panic}")
        };
        eprintln!("{message}");
        if let Some(data_dir) = dirs::data_dir() {
            let _ = std::fs::create_dir_all(&data_dir);
            let log_path = data_dir.join("Elora").join("crash.log");
            if let Some(parent) = log_path.parent() {
                let _ = std::fs::create_dir_all(parent);
                let _ = std::fs::write(log_path, &message);
            }
        }
    }));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("Elora"),
        ..Default::default()
    };

    eframe::run_native(
        "Elora",
        options,
        Box::new(|cc| {
            let mut visuals = egui::Visuals::light();
            visuals.panel_fill = BACKGROUND;
            visuals.window_fill = WHITE;
            visuals.selection.bg_fill = ACCENT_SOFT;
            visuals.selection.stroke = egui::Stroke::new(1.0, ACCENT);
            visuals.widgets.inactive.bg_fill = WHITE;
            visuals.widgets.inactive.weak_bg_fill = ACCENT_SOFT;
            visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, BORDER);
            visuals.widgets.hovered.bg_fill = HOVER;
            visuals.widgets.hovered.weak_bg_fill = HOVER;
            visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT_SOFT);
            visuals.widgets.active.bg_fill = ACCENT_SOFT;
            visuals.widgets.active.weak_bg_fill = ACCENT_SOFT;
            visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, ACCENT);
            visuals.widgets.open = visuals.widgets.hovered;
            cc.egui_ctx.set_visuals(visuals);
            cc.egui_ctx.global_style_mut(|style| {
                style.animation_time = theme::SHORT_MOTION;
                style.spacing.item_spacing = egui::vec2(8.0, 8.0);
                style.spacing.button_padding = egui::vec2(10.0, 6.0);
            });
            Ok(Box::new(EloraApp::new()))
        }),
    )
}
