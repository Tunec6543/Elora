use eframe::egui;

use crate::i18n::{self, Language};
use crate::theme::{self, MUTED, TEXT};

/// Заглушка для разделов, которые ещё не реализованы.
pub fn show(ui: &mut egui::Ui, title: &str, language: Language) {
    theme::surface_frame(egui::Margin::same(20)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(egui::RichText::new(title).size(18.0).strong().color(TEXT));
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(i18n::text(
                language,
                "This section is coming soon.",
                "Этот раздел появится позже.",
            ))
            .color(MUTED),
        );
    });
}
