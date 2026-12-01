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
pub const SURFACE_RADIUS: f32 = 18.0;
pub const CONTROL_RADIUS: f32 = 10.0;
pub const SHORT_MOTION: f32 = 0.16;
pub const PAGE_MOTION: f32 = 0.22;

pub fn surface_frame(inner_margin: egui::Margin) -> egui::Frame {
    egui::Frame::new()
        .fill(WHITE)
        .corner_radius(SURFACE_RADIUS)
        .inner_margin(inner_margin)
        .stroke(egui::Stroke::new(1.0, BORDER))
}
