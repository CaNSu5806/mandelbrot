//! The editor's own dark theme.

use egui::{Color32, CornerRadius, Stroke, Visuals};

pub const BG: Color32 = Color32::from_rgb(10, 11, 18);
pub const PANEL: Color32 = Color32::from_rgb(18, 20, 32);
pub const RAISED: Color32 = Color32::from_rgb(30, 33, 52);
pub const HOVER: Color32 = Color32::from_rgb(44, 48, 76);
pub const TEXT: Color32 = Color32::from_rgb(214, 218, 235);
pub const DIM: Color32 = Color32::from_rgb(128, 134, 160);
pub const ACCENT: Color32 = Color32::from_rgb(140, 110, 255);
pub const COLD: Color32 = Color32::from_rgb(90, 200, 250);
pub const WARN: Color32 = Color32::from_rgb(255, 170, 70);
pub const HOT: Color32 = Color32::from_rgb(255, 90, 90);

/// Applies the theme to a context. Idempotent.
pub fn apply(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(6, 7, 12);
    v.faint_bg_color = PANEL;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = COLD;
    let r = CornerRadius::same(4);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, PANEL),
        (&mut v.widgets.inactive, RAISED),
        (&mut v.widgets.hovered, HOVER),
        (&mut v.widgets.active, ACCENT.gamma_multiply(0.7)),
        (&mut v.widgets.open, HOVER),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = r;
        w.fg_stroke = Stroke::new(1.0, TEXT);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, RAISED);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.slider_width = 110.0;
        s.spacing.interact_size.y = 18.0;
    });
}
