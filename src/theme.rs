// Цветовая палитра Elora
use eframe::egui::{self, Color32};

pub const ACCENT: Color32 = Color32::from_rgb(191, 65, 33);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(250, 238, 234);
pub const BACKGROUND: Color32 = Color32::from_rgb(243, 243, 243);
pub const WHITE: Color32 = Color32::WHITE;
pub const TEXT: Color32 = Color32::from_rgb(35, 35, 35);
pub const MUTED: Color32 = Color32::from_rgb(125, 125, 125);
pub const BORDER: Color32 = Color32::from_rgb(232, 229, 227);
pub const HOVER: Color32 = Color32::from_rgb(248, 246, 245);
pub const SUCCESS: Color32 = Color32::from_rgb(74, 128, 99);
pub const WARNING: Color32 = Color32::from_rgb(185, 122, 49);
pub const CRITICAL: Color32 = Color32::from_rgb(176, 57, 48);
pub const INFO: Color32 = Color32::from_rgb(88, 125, 157);
pub const SURFACE_RADIUS: f32 = 18.0;
pub const CONTROL_RADIUS: f32 = 10.0;
pub const SHORT_MOTION: f32 = 0.16;
pub const PAGE_MOTION: f32 = 0.22;
pub const PAGE_TITLE_SIZE: f32 = 26.0;
pub const SECTION_TITLE_SIZE: f32 = 18.0;
pub const META_TEXT_SIZE: f32 = 11.0;

pub fn apply(ctx: &egui::Context) {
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
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.animation_time = SHORT_MOTION;
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
    });
}

pub fn surface_frame(inner_margin: egui::Margin) -> egui::Frame {
    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(SURFACE_RADIUS)
        .inner_margin(inner_margin)
        .stroke(egui::Stroke::new(1.0, BORDER))
}

pub fn notice(ui: &mut egui::Ui, message: &str, color: Color32) {
    state_frame(color).show(ui, |ui| {
        ui.label(egui::RichText::new(message).color(color));
    });
}

pub fn loading_notice(ui: &mut egui::Ui, message: &str) {
    state_frame(INFO).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(egui::RichText::new(message).color(MUTED));
        });
    });
}

fn state_frame(color: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(WHITE.lerp_to_gamma(color, 0.06))
        .corner_radius(CONTROL_RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .stroke(egui::Stroke::new(1.0, BORDER.lerp_to_gamma(color, 0.28)))
}
