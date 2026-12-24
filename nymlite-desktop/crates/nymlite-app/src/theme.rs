//! NymLite dark palette, spacing, radii and typography.
//!
//! Ported from `nym-vpn-app/src/styles.css` (`:root` tokens and the control
//! styles used by the Connect screen and the reusable widget kit). Colours
//! that were translucent in CSS are pre-blended here, because the map is drawn
//! as an opaque mesh and blending is cheaper done once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};

/// Set by [`install`] when the system Segoe UI Semibold face was registered.
/// [`font_semibold`]/[`font_bold`] fall back to the default proportional
/// font until then (headless tests never call `install`, and epaint panics
/// on unbound font families).
static SEGOE_SEMIBOLD: AtomicBool = AtomicBool::new(false);
static SEGOE_BOLD: AtomicBool = AtomicBool::new(false);

// ── surfaces ────────────────────────────────────────────────────────────────
pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x12);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(0x0f, 0x14, 0x19);
pub const SURFACE: Color32 = Color32::from_rgb(0x13, 0x19, 0x20);
pub const SURFACE_2: Color32 = Color32::from_rgb(0x19, 0x21, 0x2a);
pub const SURFACE_3: Color32 = Color32::from_rgb(0x20, 0x2a, 0x35);

pub const LINE: Color32 = Color32::from_rgb(0x24, 0x2c, 0x35);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x33, 0x3e, 0x4a);

// ── text ────────────────────────────────────────────────────────────────────
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xee, 0xf4);
pub const TEXT_2: Color32 = Color32::from_rgb(0xb3, 0xbf, 0xcc);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x7d, 0x8a, 0x99);

// ── accent & status ─────────────────────────────────────────────────────────
pub const ACCENT: Color32 = Color32::from_rgb(0x14, 0xe7, 0x6f);
pub const ACCENT_STRONG: Color32 = Color32::from_rgb(0x39, 0xf5, 0x8c);
/// CSS `--accent-soft` (`rgba(20, 231, 111, 0.12)`) pre-blended over `--bg`.
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x0d, 0x3a, 0x22);
pub const ACCENT_INK: Color32 = Color32::from_rgb(0x05, 0x21, 0x0f);

pub const INFO: Color32 = Color32::from_rgb(0x6a, 0xa9, 0xff);
pub const INFO_SOFT: Color32 = Color32::from_rgb(0x16, 0x21, 0x2e);
pub const WARN: Color32 = Color32::from_rgb(0xf2, 0xb8, 0x4b);
pub const WARN_SOFT: Color32 = Color32::from_rgb(0x27, 0x22, 0x19);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
pub const DANGER_SOFT: Color32 = Color32::from_rgb(0x28, 0x19, 0x19);
pub const VIOLET: Color32 = Color32::from_rgb(0xa7, 0x8b, 0xfa);
pub const VIOLET_SOFT: Color32 = Color32::from_rgb(0x1e, 0x1d, 0x2e);

/// Banner borders/text, pre-blended from the CSS rgba values over their soft
/// backgrounds (the native painter draws opaque shapes).
pub const INFO_BORDER: Color32 = Color32::from_rgb(0x25, 0x35, 0x45);
pub const WARN_BORDER: Color32 = Color32::from_rgb(0x49, 0x3c, 0x28);
pub const DANGER_BORDER: Color32 = Color32::from_rgb(0x55, 0x33, 0x33);
pub const INFO_TEXT: Color32 = Color32::from_rgb(0xcf, 0xe0, 0xff);
pub const WARN_TEXT: Color32 = Color32::from_rgb(0xf7, 0xdf, 0xae);
pub const DANGER_TEXT: Color32 = Color32::from_rgb(0xff, 0xd0, 0xd0);

/// Neutral badge/chip surfaces (`rgba(255,255,255,0.06..0.07)` over surface).
pub const NEUTRAL_SOFT: Color32 = Color32::from_rgb(0x23, 0x29, 0x30);
/// Top-bar subtle control fill (`rgba(255,255,255,0.03)` over `bg-elevated`).
pub const CONTROL_SOFT: Color32 = Color32::from_rgb(0x14, 0x1a, 0x20);
/// Connect card glass (`rgba(15,20,25,0.9)` over `bg`).
/// `rgba(15, 20, 25, 0.9)` — legacy `.connect-card` glass fill (premultiplied).
pub const CARD_GLASS: Color32 = Color32::from_rgba_premultiplied(14, 18, 23, 230);
/// Text on the accent button and dark pin border.
pub const PIN_BORDER: Color32 = Color32::from_rgb(0x05, 0x13, 0x0b);
pub const PIN_EXIT_BORDER: Color32 = Color32::from_rgb(0x12, 0x0b, 0x26);

/// Connect button `stop` state (`#df4b4b`, hover `#f05b5b`).
pub const STOP: Color32 = Color32::from_rgb(0xdf, 0x4b, 0x4b);
pub const STOP_HOVER: Color32 = Color32::from_rgb(0xf0, 0x5b, 0x5b);

// ── map ─────────────────────────────────────────────────────────────────────
pub const OCEAN: Color32 = Color32::from_rgb(0x0a, 0x11, 0x19);
pub const LAND: Color32 = Color32::from_rgb(0x1a, 0x28, 0x37);
pub const LAND_AVAILABLE: Color32 = Color32::from_rgb(0x23, 0x3a, 0x50);
pub const LAND_HOVER: Color32 = Color32::from_rgb(0x2b, 0x42, 0x5b);
/// 30% `--accent` over `--map-land`.
pub const LAND_SELECTED: Color32 = Color32::from_rgb(0x18, 0x61, 0x48);

pub const COUNTRY_STROKE: Color32 = Color32::from_rgb(0x4d, 0x66, 0x80);
pub const COUNTRY_STROKE_HOVER: Color32 = Color32::from_rgb(0x60, 0x7b, 0x96);
pub const COUNTRY_STROKE_SELECTED: Color32 = Color32::from_rgb(0x32, 0xd4, 0x7d);
/// Legacy `.wm-grid line`: `rgba(255, 255, 255, 0.045)` (premultiplied ≈ 12).
pub const GRID: Color32 = Color32::from_rgba_premultiplied(12, 12, 12, 12);

// ── radii (px) ──────────────────────────────────────────────────────────────
pub const RADIUS_SM: u8 = 8;
pub const RADIUS: u8 = 12;
pub const RADIUS_LG: u8 = 18;
pub const RADIUS_CARD: u8 = 20;
pub const RADIUS_CTA: u8 = 11;
pub const RADIUS_SIDE: u8 = 14;
pub const RADIUS_SEGMENT: u8 = 7;
pub const RADIUS_BADGE: u8 = 6;
pub const RADIUS_FLAG: u8 = 3;
pub const RADIUS_PILL: u8 = 99;
pub const TOP_BAR_HEIGHT: f32 = 60.0;

// ── spacing (px) ────────────────────────────────────────────────────────────
pub const GAP_XS: f32 = 6.0;
pub const GAP_SM: f32 = 8.0;
pub const GAP: f32 = 12.0;
pub const GAP_LG: f32 = 16.0;
pub const GAP_XL: f32 = 20.0;
pub const CONTENT_MAX_WIDTH: f32 = 1240.0;
pub const CONNECT_CARD_WIDTH: f32 = 740.0;

// ── typography (px) ─────────────────────────────────────────────────────────
pub const FONT_XS: f32 = 10.5;
pub const FONT_SM: f32 = 12.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_MD: f32 = 14.0;
pub const FONT_PAGE_TITLE: f32 = 24.0;
pub const FONT_CONNECT_STATE: f32 = 15.0;
pub const FONT_ROUTE_MAIN: f32 = 15.5;
pub const FONT_CTA: f32 = 14.5;

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Legacy weights 550–650 (`--font` Segoe UI at 550–650) map to the system
/// Segoe UI Semibold face when [`install`] registered it.
pub fn font_semibold(size: f32) -> FontId {
    if SEGOE_SEMIBOLD.load(Ordering::Relaxed) {
        FontId::new(size, FontFamily::Name("segoeui-semibold".into()))
    } else {
        font(size)
    }
}

/// Legacy weights 680–700 map to the system Segoe UI Bold face when
/// [`install`] registered it.
pub fn font_bold(size: f32) -> FontId {
    if SEGOE_BOLD.load(Ordering::Relaxed) {
        FontId::new(size, FontFamily::Name("segoeui-bold".into()))
    } else {
        font_semibold(size)
    }
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Registers the system Segoe UI faces (legacy `--font: 'Segoe UI Variable
/// Text', 'Segoe UI', …`) so regular text, and [`font_semibold`]/
/// [`font_bold`] text at CSS weights 550–700, render with the same faces as
/// the legacy WebView2 UI. Best-effort: missing files keep the egui defaults.
fn install_segoe_ui(ctx: &egui::Context) {
    let fonts_dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let load = |file: &str| std::fs::read(fonts_dir.join(file)).ok();

    let mut defs = FontDefinitions::default();
    let mut regular_loaded = false;
    if let Some(bytes) = load("segoeui.ttf") {
        defs.font_data
            .insert("segoeui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        regular_loaded = true;
    }
    if regular_loaded {
        let proportional = defs.families.entry(FontFamily::Proportional).or_default();
        proportional.insert(0, "segoeui".to_owned());
    }
    if let Some(bytes) = load("seguisb.ttf") {
        defs.font_data.insert(
            "segoeui-semibold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        defs.families.insert(
            FontFamily::Name("segoeui-semibold".into()),
            vec!["segoeui-semibold".to_owned(), "Ubuntu-Light".to_owned()],
        );
        SEGOE_SEMIBOLD.store(true, Ordering::Relaxed);
    }
    if let Some(bytes) = load("segoeuib.ttf") {
        defs.font_data.insert(
            "segoeui-bold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        defs.families.insert(
            FontFamily::Name("segoeui-bold".into()),
            vec!["segoeui-bold".to_owned(), "Ubuntu-Light".to_owned()],
        );
        SEGOE_BOLD.store(true, Ordering::Relaxed);
    }
    if regular_loaded
        || SEGOE_SEMIBOLD.load(Ordering::Relaxed)
        || SEGOE_BOLD.load(Ordering::Relaxed)
    {
        ctx.set_fonts(defs);
    }
}

pub fn install(ctx: &egui::Context) {
    install_segoe_ui(ctx);
    let mut visuals = egui::Visuals::dark();

    visuals.panel_fill = BG;
    // egui draws hover tooltips in its window frame; theme it as the single
    // tooltip card (the old inner framed card in `tooltips::tooltip_body`
    // made every tooltip a box-in-a-box).
    visuals.window_fill = SURFACE_2;
    visuals.extreme_bg_color = SURFACE_2;
    visuals.faint_bg_color = SURFACE_2;
    visuals.code_bg_color = SURFACE_2;
    visuals.window_stroke = Stroke::new(1.0_f32, LINE_STRONG);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = DANGER;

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
        (
            TextStyle::Body,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(FONT_SM, FontFamily::Monospace),
        ),
    ]
    .into();
    ctx.set_style(style);
}
