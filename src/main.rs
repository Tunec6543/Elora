mod app;
mod browser;
mod disks;
mod duplicates;
mod files;
mod format;
mod i18n;
mod nav;
mod preferences;
mod search;
mod storage;
mod theme;
mod ui;

use app::EloraApp;
use eframe::egui;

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
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(EloraApp::new()))
        }),
    )
}
