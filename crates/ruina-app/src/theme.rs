use egui::{Color32, CornerRadius, Stroke, Visuals};
use ruina_core::Rarity;

pub const BG_DARK: Color32 = Color32::from_rgb(20, 18, 22);
pub const PANEL_BG: Color32 = Color32::from_rgb(30, 26, 34);
pub const CARD_BG: Color32 = Color32::from_rgb(38, 33, 42);
pub const GOLD: Color32 = Color32::from_rgb(201, 164, 92);
pub const PARCHMENT: Color32 = Color32::from_rgb(234, 224, 208);
pub const MUTED_TEXT: Color32 = Color32::from_rgb(162, 152, 140);
pub const CRIMSON: Color32 = Color32::from_rgb(184, 59, 59);
pub const EMERALD: Color32 = Color32::from_rgb(79, 168, 111);
pub const AZURE: Color32 = Color32::from_rgb(92, 148, 201);

pub fn apply_ruina_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = BG_DARK;
    visuals.panel_fill = BG_DARK;
    visuals.faint_bg_color = PANEL_BG;
    visuals.extreme_bg_color = Color32::from_rgb(13, 12, 15);
    visuals.widgets.noninteractive.bg_fill = PANEL_BG;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, PARCHMENT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(65, 55, 48));
    visuals.widgets.inactive.bg_fill = CARD_BG;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, PARCHMENT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(80, 68, 52));
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(54, 46, 56);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, GOLD);
    visuals.widgets.active.bg_fill = Color32::from_rgb(72, 58, 45);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, GOLD);
    visuals.selection.bg_fill = Color32::from_rgb(112, 86, 44);
    visuals.selection.stroke = Stroke::new(1.0_f32, PARCHMENT);
    visuals.window_corner_radius = CornerRadius::same(4);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(7.0, 4.0);
    ctx.set_style(style);
}

pub fn rarity_color(r: Rarity) -> Color32 {
    match r {
        Rarity::Common => Color32::from_rgb(120, 175, 130),
        Rarity::Uncommon => AZURE,
        Rarity::Rare => Color32::from_rgb(168, 112, 210),
        Rarity::Unique => GOLD,
        Rarity::Special => CRIMSON,
    }
}

pub fn badge(ui: &mut egui::Ui, label: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.22))
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(10.5).color(color).strong());
        });
}
