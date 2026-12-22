//! NymLite dark palette, ported from `nym-vpn-app/src/styles.css`.
//!
//! Colours that were translucent in CSS are pre-blended here, because the map
//! is drawn as an opaque mesh and blending is cheaper done once.

use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x12);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(0x0f, 0x14, 0x19);
pub const SURFACE: Color32 = Color32::from_rgb(0x13, 0x19, 0x20);
pub const SURFACE_2: Color32 = Color32::from_rgb(0x19, 0x21, 0x2a);
pub const SURFACE_3: Color32 = Color32::from_rgb(0x20, 0x2a, 0x35);

pub const LINE: Color32 = Color32::from_rgb(0x24, 0x2c, 0x35);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x33, 0x3e, 0x4a);

pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xee, 0xf4);
pub const TEXT_2: Color32 = Color32::from_rgb(0xb3, 0xbf, 0xcc);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x7d, 0x8a, 0x99);

pub const ACCENT: Color32 = Color32::from_rgb(0x14, 0xe7, 0x6f);
pub const ACCENT_STRONG: Color32 = Color32::from_rgb(0x39, 0xf5, 0x8c);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x0d, 0x3a, 0x22);
pub const WARN: Color32 = Color32::from_rgb(0xf2, 0xb8, 0x4b);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);

pub const OCEAN: Color32 = Color32::from_rgb(0x0a, 0x11, 0x19);
pub const LAND: Color32 = Color32::from_rgb(0x1a, 0x28, 0x37);
pub const LAND_AVAILABLE: Color32 = Color32::from_rgb(0x23, 0x3a, 0x50);
pub const LAND_HOVER: Color32 = Color32::from_rgb(0x2b, 0x42, 0x5b);
/// 30% `--accent` over `--map-land`.
pub const LAND_SELECTED: Color32 = Color32::from_rgb(0x18, 0x61, 0x48);

pub const COUNTRY_STROKE: Color32 = Color32::from_rgb(0x2f, 0x40, 0x52);
pub const COUNTRY_STROKE_HOVER: Color32 = Color32::from_rgb(0x60, 0x7b, 0x96);
pub const COUNTRY_STROKE_SELECTED: Color32 = Color32::from_rgb(0x32, 0xd4, 0x7d);
pub const GRID: Color32 = Color32::from_rgb(0x15, 0x1b, 0x22);

pub fn install(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();

    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = SURFACE_2;
    visuals.faint_bg_color = SURFACE_2;
    visuals.code_bg_color = SURFACE_2;
    visuals.window_stroke = Stroke::new(1.0_f32, LINE);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = Color32::from_rgb(0xf2, 0xb8, 0x4b);
    visuals.error_fg_color = Color32::from_rgb(0xf2, 0x6b, 0x6b);

    let w = &mut visuals.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_2);

    w.inactive.bg_fill = SURFACE_2;
    w.inactive.weak_bg_fill = SURFACE_2;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);

    w.hovered.bg_fill = SURFACE_3;
    w.hovered.weak_bg_fill = SURFACE_3;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, LINE_STRONG);
    w.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);

    w.active.bg_fill = SURFACE_3;
    w.active.weak_bg_fill = SURFACE_3;
    w.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0_f32, TEXT);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.scroll.bar_width = 10.0;
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        ),
    ]
    .into();
    ctx.set_style(style);
}
