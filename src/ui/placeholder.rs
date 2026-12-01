use eframe::egui;

use crate::theme::{MUTED, TEXT, WHITE};

/// Заглушка для разделов, которые ещё не реализованы.
pub fn show(ui: &mut egui::Ui, title: &str) {
    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(18.0)
        .inner_margin(20.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(egui::RichText::new(title).size(18.0).strong().color(TEXT));
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Этот раздел появится позже.").color(MUTED));
        });
}
