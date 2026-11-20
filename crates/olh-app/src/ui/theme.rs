//! Colors and style. Dark, high-contrast and calm: this is read at a glance
//! in a dim venue, often from an arm's length away.

use eframe::egui::{self, Color32, Stroke};

pub const BACKGROUND: Color32 = Color32::from_rgb(17, 19, 23);
pub const PANEL: Color32 = Color32::from_rgb(25, 28, 34);
pub const STRIP: Color32 = Color32::from_rgb(33, 37, 45);
pub const SLOT: Color32 = Color32::from_rgb(47, 53, 64);
pub const SLOT_BYPASSED: Color32 = Color32::from_rgb(38, 41, 48);
pub const BORDER: Color32 = Color32::from_rgb(58, 64, 76);
pub const ACCENT: Color32 = Color32::from_rgb(66, 153, 245);
pub const GOOD: Color32 = Color32::from_rgb(64, 196, 112);
pub const WARN: Color32 = Color32::from_rgb(238, 186, 62);
pub const DANGER: Color32 = Color32::from_rgb(232, 78, 68);
pub const TEXT: Color32 = Color32::from_rgb(226, 229, 236);
pub const TEXT_DIM: Color32 = Color32::from_rgb(138, 146, 160);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = STRIP;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = SLOT;
    visuals.widgets.inactive.weak_bg_fill = SLOT;
    visuals.widgets.hovered.bg_fill = SLOT.gamma_multiply(1.25);
    visuals.widgets.hovered.weak_bg_fill = SLOT.gamma_multiply(1.25);
    visuals.widgets.active.bg_fill = ACCENT.gamma_multiply(0.7);
    visuals.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.7);
    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 24.0;
        for font in style.text_styles.values_mut() {
            font.size = (font.size * 1.08).round();
        }
    });
}
