use eframe::egui;

use crate::theme::{ACCENT_SOFT, MUTED, TEXT, WHITE};

pub fn show(ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Frame::new()
            .fill(WHITE)
            .corner_radius(18.0)
            .inner_margin(20.0)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(egui::RichText::new("Settings").size(18.0).strong().color(TEXT));
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Configure Elora and use these shortcuts while browsing folders.",
                    )
                    .color(MUTED),
                );

                ui.add_space(18.0);
                ui.label(
                    egui::RichText::new("KEYBOARD SHORTCUTS")
                        .size(11.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(10.0);

                shortcut(ui, "Enter", "Open the selected folder or file");
                shortcut(ui, "Backspace / Alt+Left", "Go back");
                shortcut(ui, "Alt+Right", "Go forward");
                shortcut(ui, "Alt+Up", "Go to the parent folder");
                shortcut(ui, "Ctrl+N", "Create a new folder");
                shortcut(ui, "Ctrl+C", "Copy the selected item");
                shortcut(ui, "Ctrl+X", "Cut the selected item");
                shortcut(ui, "Ctrl+V", "Paste into the current folder");
                shortcut(ui, "F2", "Rename the selected item");
                shortcut(ui, "Delete", "Delete the selected item");
                shortcut(ui, "F5", "Refresh the current folder");
                shortcut(ui, "Ctrl+L", "Focus the folder address bar");
                shortcut(ui, "Ctrl+F", "Focus folder search");

                ui.add_space(14.0);
                egui::Frame::new()
                    .fill(ACCENT_SOFT)
                    .corner_radius(10.0)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(
                                "Tip: Click an item once to select it, double-click to open it, and right-click for the context menu.",
                            )
                            .color(TEXT),
                        );
                    });
            });
    });
}

fn shortcut(ui: &mut egui::Ui, keys: &str, description: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 28.0],
            egui::Label::new(egui::RichText::new(keys).strong().color(TEXT)),
        );
        ui.label(egui::RichText::new(description).color(MUTED));
    });
}
