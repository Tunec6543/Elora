mod app;
mod browser;
mod disks;
mod files;
mod format;
mod nav;
mod theme;
mod ui;

use app::EloraApp;
use eframe::egui;

fn main() -> eframe::Result {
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
        Box::new(|_cc| Ok(Box::new(EloraApp::new()))),
    )
}
