//! Reusable widget kit ported from `nym-vpn-app/src/styles.css`.
//!
//! Every control mirrors the legacy CSS metrics and colors (see `theme.rs`)
//! and is drawn with egui's painter so the screens can keep exact spacing
//! while staying dependency-free. Screen modules should compose these instead
//! of re-implementing buttons/badges/etc.

pub mod app_icon;
pub mod badges;
pub mod buttons;
pub mod inputs;
pub mod lists;
pub mod popovers;
pub mod segmented;
pub mod toggles;
pub mod tooltips;

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, pos2, vec2};

/// Measures a single line of text in the given font.
pub fn text_width(painter: &Painter, text: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

/// Truncates `text` with an ellipsis so it fits `max_width` pixels.
pub fn truncate_text(painter: &Painter, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if text_width(painter, text, font.clone()) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if text_width(painter, &candidate, font.clone()) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// Paints a single-line truncated label left-aligned at `left_center.y`.
pub fn paint_text_left(
    painter: &Painter,
    left_center: Pos2,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let shown = truncate_text(painter, text, font.clone(), max_width);
    let rect = painter.text(left_center, Align2::LEFT_CENTER, &shown, font, color);
    rect.width()
}

/// Small helper to build a rect from a top-left point and size.
pub fn rect_at(top_left: Pos2, width: f32, height: f32) -> Rect {
    Rect::from_min_size(top_left, vec2(width, height))
}

/// Centers a rect of `size` within `bounds`.
pub fn centered_in(bounds: Rect, size: eframe::egui::Vec2) -> Rect {
    Rect::from_center_size(bounds.center(), size)
}

/// Aligns a point `p` at the vertical center of `rect` from the left.
pub fn left_center(rect: Rect, offset_x: f32) -> Pos2 {
    pos2(rect.left() + offset_x, rect.center().y)
}

/// Blend helper: opaque mix of `fg` over `bg` with `alpha` in 0..=1.
pub fn mix(bg: Color32, fg: Color32, alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    let ch = |b: u8, f: u8| -> u8 {
        (b as f32 + (f as f32 - b as f32) * a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(ch(bg.r(), fg.r()), ch(bg.g(), fg.g()), ch(bg.b(), fg.b()))
}

/// Dims a color for disabled controls (legacy `opacity: 0.45`).
pub fn disabled(color: Color32, opacity: f32) -> Color32 {
    mix(color, Color32::TRANSPARENT, 1.0 - opacity)
}
