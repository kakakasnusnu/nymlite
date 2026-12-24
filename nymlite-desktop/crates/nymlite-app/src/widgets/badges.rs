//! Badges, count chips, banner panels, status dots and spinners.

use std::f32::consts::TAU;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Margin, Painter, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, vec2,
};

use crate::icons::{Icon, paint_icon};
use crate::theme;

use super::{text_width, truncate_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Residential,
    Datacenter,
    Unknown,
    Violet,
    Warn,
    Staged,
    Danger,
}

impl BadgeTone {
    pub fn colors(self) -> (Color32, Color32) {
        match self {
            Self::Neutral => (theme::NEUTRAL_SOFT, theme::TEXT_2),
            Self::Residential => (theme::ACCENT_SOFT, theme::ACCENT_STRONG),
            Self::Datacenter => (theme::INFO_SOFT, theme::INFO),
            Self::Unknown => (Color32::from_rgb(0x20, 0x26, 0x2d), theme::TEXT_DIM),
            Self::Violet | Self::Staged => (theme::VIOLET_SOFT, theme::VIOLET),
            Self::Warn => (theme::WARN_SOFT, theme::WARN),
            Self::Danger => (theme::DANGER_SOFT, theme::DANGER),
        }
    }
}

/// Paints a `.badge` from `top_left`, returning its rect.
pub fn paint_badge(
    painter: &Painter,
    top_left: Pos2,
    text: &str,
    tone: BadgeTone,
    height: f32,
    font_size: f32,
    padding_x: f32,
) -> Rect {
    let font = theme::font_semibold(font_size);
    let text_w = text_width(painter, text, font.clone());
    let width = text_w + padding_x * 2.0;
    let rect = Rect::from_min_size(top_left, vec2(width, height));
    let (bg, fg) = tone.colors();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_BADGE), bg);
    painter.text(rect.center(), Align2::CENTER_CENTER, text, font, fg);
    rect
}

/// Public size helper for layout code that needs to place route meta badges.
pub fn badge_width(painter: &Painter, text: &str, font_size: f32, padding_x: f32) -> f32 {
    text_width(painter, text, theme::font_semibold(font_size)) + padding_x * 2.0
}

/// Inline `.badge` widget (height 21, padding 8, 11px bold).
pub fn badge(ui: &mut Ui, text: &str, tone: BadgeTone) -> Response {
    let font = theme::font_semibold(11.0);
    let width = text_width(ui.painter(), text, font) + 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 21.0), Sense::hover());
    paint_badge(ui.painter(), rect.min, text, tone, 21.0, 11.0, 8.0);
    response
}

/// `.count-chip` (height 20, padding 7, 11.5px).
pub fn count_chip(ui: &mut Ui, text: &str, tone: BadgeTone, icon: Option<Icon>) -> Response {
    let font = theme::font_semibold(11.5);
    let text_w = text_width(ui.painter(), text, font.clone());
    let icon_w = if icon.is_some() { 11.0 + 4.0 } else { 0.0 };
    let width = text_w + icon_w + 14.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
    let (bg, fg) = match tone {
        BadgeTone::Residential => (theme::ACCENT_SOFT, theme::ACCENT_STRONG),
        BadgeTone::Datacenter => (theme::INFO_SOFT, theme::INFO),
        _ => (Color32::from_rgb(0x21, 0x27, 0x2d), theme::TEXT_2),
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_BADGE), bg);
    let mut x = rect.left() + 7.0;
    if let Some(icon) = icon {
        paint_icon(
            ui.painter(),
            Pos2::new(x + 5.5, rect.center().y),
            11.0,
            icon,
            fg,
            1.8 * 11.0 / 24.0,
        );
        x += 15.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        fg,
    );
    response
}

/// `.banner` panel with an optional strong heading and wrapped body text.
pub fn banner(
    ui: &mut Ui,
    kind: BannerKind,
    icon: Icon,
    strong: Option<&str>,
    text: &str,
) -> Response {
    let (bg, border, icon_color, text_color) = kind.colors();
    let frame = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(14, 11));

    frame
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    icon_rect.center(),
                    16.0,
                    icon,
                    icon_color,
                    1.8,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if let Some(strong) = strong {
                        ui.label(
                            egui::RichText::new(strong)
                                .size(theme::FONT_BODY)
                                .strong()
                                .color(text_color),
                        );
                    }
                    if !text.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(text)
                                    .size(theme::FONT_BODY)
                                    .color(text_color),
                            )
                            .wrap(),
                        );
                    }
                });
            });
        })
        .response
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerKind {
    Info,
    Warn,
    Danger,
    Neutral,
}

impl BannerKind {
    pub fn colors(self) -> (Color32, Color32, Color32, Color32) {
        match self {
            Self::Info => (
                theme::INFO_SOFT,
                theme::INFO_BORDER,
                theme::INFO,
                theme::INFO_TEXT,
            ),
            Self::Warn => (
                theme::WARN_SOFT,
                theme::WARN_BORDER,
                theme::WARN,
                theme::WARN_TEXT,
            ),
            Self::Danger => (
                theme::DANGER_SOFT,
                theme::DANGER_BORDER,
                theme::DANGER,
                theme::DANGER_TEXT,
            ),
            Self::Neutral => (theme::SURFACE, theme::LINE, theme::TEXT_2, theme::TEXT_2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotTone {
    Neutral,
    Ok,
    Warn,
    Err,
}

impl DotTone {
    fn colors(self) -> (Color32, Option<(u8, u8, u8)>) {
        match self {
            Self::Neutral => (theme::TEXT_DIM, None),
            Self::Ok => (theme::ACCENT, Some((20, 231, 111))),
            Self::Warn => (theme::WARN, Some((242, 184, 75))),
            Self::Err => (theme::DANGER, Some((255, 107, 107))),
        }
    }
}

/// Legacy CSS pulse opacity: 1.4 s ease-in-out between 1 and 0.35.
pub fn pulse_opacity(time: f64) -> f32 {
    let phase = (time / 1.4).fract() as f32;
    let wave = 0.5 - 0.5 * (phase * TAU).cos();
    1.0 - 0.65 * wave
}

/// Paints the `.dot` indicator (8 px dot + 3 px soft ring, optional pulse).
pub fn paint_dot(painter: &Painter, center: Pos2, tone: DotTone, pulse: bool, time: f64) {
    let opacity = if pulse { pulse_opacity(time) } else { 1.0 };
    let (color, ring) = tone.colors();
    if let Some((r, g, b)) = ring {
        painter.circle_filled(
            center,
            7.0,
            Color32::from_rgba_unmultiplied(r, g, b, (31.0 * opacity) as u8),
        );
    }
    painter.circle_filled(center, 4.0, color.gamma_multiply(opacity));
}

/// Inline `.dot` widget (8x8 allocation, ring may overhang).
pub fn status_dot(ui: &mut Ui, tone: DotTone, pulse: bool, time: f64) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    paint_dot(ui.painter(), rect.center(), tone, pulse, time);
    response
}

/// Circular `.spinner` arc (0.8 s per revolution).
pub fn paint_spinner(painter: &Painter, center: Pos2, size: f32, color: Color32, time: f64) {
    let radius = (size - 2.0) * 0.5;
    let rotation = (time / 0.8).fract() as f32 * TAU;
    let points: Vec<Pos2> = (0..=28)
        .map(|i| {
            let a = rotation - std::f32::consts::FRAC_PI_2 + TAU * 0.75 * (i as f32 / 28.0);
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
}

/// Paints a bordered error banner entirely with a painter, returning its rect.
/// Used by the Connect card where layout height is computed up front.
#[allow(clippy::too_many_arguments)]
pub fn paint_error_banner(painter: &Painter, rect: Rect, strong: &str, text: &str) -> f32 {
    let (bg, border, icon_color, text_color) = BannerKind::Danger.colors();
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let icon_center = Pos2::new(rect.left() + 14.0 + 8.0, rect.top() + 11.0 + 8.0);
    paint_icon(painter, icon_center, 16.0, Icon::Alert, icon_color, 1.8);

    let text_left = rect.left() + 14.0 + 16.0 + 10.0;
    let max_width = (rect.width() - (text_left - rect.left()) - 14.0).max(10.0);
    let strong_font = theme::font_bold(theme::FONT_BODY);
    let body_font = theme::font(theme::FONT_BODY);
    let strong_rect = painter.text(
        Pos2::new(text_left, rect.top() + 11.0),
        Align2::LEFT_TOP,
        strong,
        strong_font,
        text_color,
    );
    let body_galley = painter.layout(text.to_owned(), body_font, text_color, max_width);
    let body_pos = Pos2::new(text_left, strong_rect.bottom() + 2.0);
    let body_size = body_galley.size();
    painter.galley(body_pos, body_galley, text_color);
    let content_bottom = body_pos.y + body_size.y + 11.0;
    content_bottom.max(rect.top() + 40.0)
}

/// Measures how tall the painted error banner will be for a given width.
pub fn error_banner_height(painter: &Painter, width: f32, strong: &str, text: &str) -> f32 {
    let text_left = 14.0 + 16.0 + 10.0;
    let max_width = (width - text_left - 14.0).max(10.0);
    let strong_font = theme::font_bold(theme::FONT_BODY);
    let strong_w = truncate_text(painter, strong, strong_font.clone(), max_width);
    let _ = strong_w;
    let strong_height = painter
        .layout_no_wrap(strong.to_owned(), strong_font, Color32::WHITE)
        .size()
        .y;
    let body = painter.layout(
        text.to_owned(),
        theme::font(theme::FONT_BODY),
        Color32::WHITE,
        max_width,
    );
    (11.0 + strong_height + 2.0 + body.size().y + 11.0).max(40.0)
}
