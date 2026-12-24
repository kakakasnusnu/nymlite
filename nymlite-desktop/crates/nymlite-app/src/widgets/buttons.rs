//! Buttons ported from `styles.css`: `.btn` variants, `.icon-btn`,
//! `.top-refresh`, `.top-nav-btn` and `.connect-action`.

use std::f32::consts::TAU;

use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    Ui, Vec2, vec2,
};

use crate::icons::{Icon, paint_icon};
use crate::theme;
use crate::widgets::badges::paint_spinner;

use super::{disabled, text_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    Secondary,
    Primary,
    Ghost,
    Danger,
}

fn style_colors(style: ButtonStyle, hovered: bool) -> (Color32, Stroke, Color32) {
    match style {
        ButtonStyle::Secondary => (
            if hovered {
                theme::SURFACE_3
            } else {
                theme::SURFACE_2
            },
            Stroke::new(1.0_f32, theme::LINE_STRONG),
            theme::TEXT,
        ),
        ButtonStyle::Primary => (
            if hovered {
                theme::ACCENT_STRONG
            } else {
                theme::ACCENT
            },
            Stroke::NONE,
            theme::ACCENT_INK,
        ),
        ButtonStyle::Ghost => (
            if hovered {
                Color32::from_rgba_unmultiplied(255, 255, 255, 14)
            } else {
                Color32::TRANSPARENT
            },
            Stroke::NONE,
            if hovered { theme::TEXT } else { theme::TEXT_2 },
        ),
        ButtonStyle::Danger => (
            if hovered {
                theme::DANGER_SOFT
            } else {
                Color32::TRANSPARENT
            },
            Stroke::new(1.0_f32, theme::DANGER_BORDER),
            theme::DANGER,
        ),
    }
}

fn paint_button_at(
    ui: &Ui,
    rect: Rect,
    label: &str,
    style: ButtonStyle,
    _height: f32,
    font_size: f32,
    radius: u8,
    enabled: bool,
    icon: Option<Icon>,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("btn", label, rect.min.x as i32, rect.min.y as i32)),
        sense,
    );
    let hovered = enabled && response.hovered();
    let (mut fill, mut stroke, mut fg) = style_colors(style, hovered);
    if !enabled {
        fill = disabled(fill, 0.45);
        fg = disabled(fg, 0.45);
        stroke.color = disabled(stroke.color, 0.45);
    }
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(radius),
        fill,
        stroke,
        StrokeKind::Inside,
    );

    let font = theme::font_semibold(font_size);
    let text_w = text_width(painter, label, font.clone());
    let icon_w = if icon.is_some() { 16.0 + 8.0 } else { 0.0 };
    let group_w = text_w + icon_w;
    let start_x = rect.center().x - group_w * 0.5;
    if let Some(icon) = icon {
        paint_icon(
            painter,
            Pos2::new(start_x + 8.0, rect.center().y),
            16.0,
            icon,
            fg,
            1.8,
        );
    }
    painter.text(
        Pos2::new(start_x + icon_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if hovered {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
    .with_new_rect(rect)
}

/// `.btn` widget (height 36, padding 16, 13px semibold).
pub fn button(ui: &mut Ui, label: &str, style: ButtonStyle) -> Response {
    let font = theme::font_semibold(13.0);
    let width = text_width(ui.painter(), label, font) + 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    paint_button_at(
        ui,
        rect,
        label,
        style,
        36.0,
        13.0,
        10,
        ui.is_enabled(),
        None,
    )
}

/// `.btn.sm` / `.btn.sm.ghost` (height 30, padding 12, 12.5px).
pub fn small_button(ui: &mut Ui, label: &str, style: ButtonStyle) -> Response {
    let font = theme::font(12.5);
    let width = text_width(ui.painter(), label, font) + 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
    paint_button_at(ui, rect, label, style, 30.0, 12.5, 8, ui.is_enabled(), None)
}

/// `.btn` with an optional inline spinner and an explicit enabled state. Used
/// by onboarding's "Adding account…" primary action.
pub fn button_busy(
    ui: &mut Ui,
    label: &str,
    style: ButtonStyle,
    enabled: bool,
    busy: bool,
    time: f64,
) -> Response {
    let font = theme::font_semibold(13.0);
    let text_w = text_width(ui.painter(), label, font.clone());
    let spinner_w = if busy { 16.0 + 8.0 } else { 0.0 };
    let width = text_w + spinner_w + 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    let effective_enabled = enabled && !busy;
    let sense = if effective_enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("btn-busy", rect.min.x as i32, rect.min.y as i32)),
        sense,
    );
    let hovered = effective_enabled && response.hovered();
    let (mut fill, mut stroke, mut fg) = style_colors(style, hovered);
    let spinner_color = fg;
    if !effective_enabled {
        fill = disabled(fill, 0.45);
        fg = disabled(fg, 0.45);
        stroke.color = disabled(stroke.color, 0.45);
    }
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(10),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    let group_w = text_w + spinner_w;
    let start_x = rect.center().x - group_w * 0.5;
    if busy {
        paint_spinner(
            painter,
            Pos2::new(start_x + 8.0, rect.center().y),
            16.0,
            spinner_color,
            time,
        );
    }
    painter.text(
        Pos2::new(start_x + spinner_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if hovered {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
    .with_new_rect(rect)
}

/// `.link-btn` underlined inline text button (onboarding sign-up/sign-in).
pub fn link_button(ui: &mut Ui, label: &str) -> Response {
    let font = theme::font(12.5);
    let text_w = text_width(ui.painter(), label, font.clone());
    let (rect, response) = ui.allocate_exact_size(vec2(text_w, 18.0), Sense::click());
    let hovered = response.hovered();
    let color = if hovered {
        theme::ACCENT_STRONG
    } else {
        theme::TEXT_2
    };
    let painter = ui.painter();
    let galley_rect = painter.text(
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    let underline = if hovered {
        color
    } else {
        Color32::from_rgb(0x4a, 0x53, 0x5e)
    };
    painter.line_segment(
        [
            Pos2::new(rect.left(), galley_rect.bottom() + 2.0),
            Pos2::new(rect.right(), galley_rect.bottom() + 2.0),
        ],
        Stroke::new(1.0_f32, underline),
    );
    if hovered {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// `.icon-btn` (34x34, radius 9, 16 px icon).
pub fn icon_button(ui: &mut Ui, icon: Icon) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(9),
        if hovered {
            theme::SURFACE_2
        } else {
            theme::SURFACE
        },
        Stroke::new(1.0_f32, theme::LINE),
        StrokeKind::Inside,
    );
    paint_icon(
        painter,
        rect.center(),
        16.0,
        icon,
        if hovered { theme::TEXT } else { theme::TEXT_2 },
        1.8,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Top-bar Refresh pill. `rect` is the hit/paint area (height 34).
pub fn refresh_button_at(ui: &Ui, rect: Rect, busy: bool, time: f64) -> Response {
    let enabled = !busy && ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new("top-refresh"), sense);
    let hovered = enabled && response.hovered();
    let painter = ui.painter();
    let (mut fill, mut border, mut fg) = (
        if hovered {
            theme::SURFACE_2
        } else {
            theme::CONTROL_SOFT
        },
        if hovered {
            theme::LINE_STRONG
        } else {
            theme::LINE
        },
        if hovered { theme::TEXT } else { theme::TEXT_2 },
    );
    if !enabled {
        // `.top-refresh:disabled { opacity: 0.7 }` dims the whole pill.
        fill = disabled(fill, 0.7);
        border = disabled(border, 0.7);
        fg = disabled(fg, 0.7);
    }
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let icon_center = Pos2::new(rect.left() + 14.0 + 7.5, rect.center().y);
    if busy {
        paint_spinner(painter, icon_center, 15.0, fg, time);
    } else {
        paint_icon(
            painter,
            icon_center,
            15.0,
            Icon::Refresh,
            if hovered { theme::ACCENT } else { fg },
            1.8,
        );
    }
    let label = if busy { "Changing…" } else { "Refresh" };
    painter.text(
        Pos2::new(rect.left() + 14.0 + 15.0 + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(12.5),
        fg,
    );
    if hovered {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

pub fn refresh_button_size(ui: &Ui, busy: bool) -> Vec2 {
    let painter = ui.painter();
    let label = if busy { "Changing…" } else { "Refresh" };
    let text_w = text_width(painter, label, theme::font(12.5));
    vec2(14.0 + 15.0 + 7.0 + text_w + 14.0, 34.0)
}

/// `.top-nav-btn` pill button. `rect` is the hit/paint area (height 34).
pub fn nav_button_at(
    ui: &Ui,
    rect: Rect,
    label: &str,
    icon: Icon,
    active: bool,
    live_dot: bool,
    pulse: Option<Color32>,
) -> Response {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("top-nav", label)),
        Sense::click(),
    );
    let hovered = response.hovered();
    let painter = ui.painter();
    let fill = if active {
        theme::SURFACE_3
    } else if hovered {
        Color32::from_rgba_unmultiplied(255, 255, 255, 14)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_PILL), fill);
    if active {
        // `.top-nav-btn.active { box-shadow: 0 1px 0 rgba(255,255,255,.05) inset }`
        let y = rect.top() + 1.0;
        painter.line_segment(
            [
                Pos2::new(rect.left() + 17.0, y),
                Pos2::new(rect.right() - 17.0, y),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 13)),
        );
    }
    let fg = if let Some(c) = pulse {
        c
    } else if active {
        theme::TEXT
    } else if hovered {
        theme::TEXT
    } else {
        theme::TEXT_2
    };
    let icon_color = if let Some(c) = pulse {
        c
    } else if active {
        theme::ACCENT
    } else {
        // `.top-nav-btn svg { opacity: 0.85 }`
        fg.gamma_multiply(0.85)
    };
    let text_font = theme::font_semibold(13.0);
    let text_w = text_width(painter, label, text_font.clone());
    let dot_w = if live_dot { 6.0 + 8.0 } else { 0.0 };
    let group_w = 16.0 + 8.0 + text_w + dot_w;
    let start_x = rect.center().x - group_w * 0.5;
    paint_icon(
        painter,
        Pos2::new(start_x + 8.0, rect.center().y),
        16.0,
        icon,
        icon_color,
        1.8 * 16.0 / 24.0,
    );
    painter.text(
        Pos2::new(start_x + 24.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        text_font,
        fg,
    );
    if live_dot {
        let dot_center = Pos2::new(start_x + 24.0 + text_w + 8.0 + 3.0, rect.center().y);
        painter.circle_filled(dot_center, 6.0, theme::ACCENT_SOFT);
        painter.circle_filled(dot_center, 3.0, theme::ACCENT);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn nav_button_size(ui: &Ui, label: &str, live_dot: bool) -> Vec2 {
    let text_w = text_width(ui.painter(), label, theme::font_semibold(13.0));
    let dot_w = if live_dot { 14.0 } else { 0.0 };
    vec2(15.0 + 16.0 + 8.0 + text_w + dot_w + 15.0, 34.0)
}

/// `.connect-action` button (46 px tall, radius 11, 14.5 px).
pub fn connect_action_at(
    ui: &Ui,
    rect: Rect,
    label: &str,
    stop: bool,
    disabled_button: bool,
    busy: bool,
    time: f64,
) -> Response {
    let enabled = !disabled_button;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new("connect-action"), sense);
    let hovered = enabled && response.hovered();

    let (fill, fg) = if stop {
        (
            if hovered {
                theme::STOP_HOVER
            } else {
                theme::STOP
            },
            Color32::WHITE,
        )
    } else {
        (
            if hovered {
                theme::ACCENT_STRONG
            } else {
                theme::ACCENT
            },
            theme::ACCENT_INK,
        )
    };
    let (fill, fg) = if enabled {
        (fill, fg)
    } else {
        (disabled(fill, 0.45), disabled(fg, 0.45))
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_CTA), fill);

    let font = theme::font_bold(theme::FONT_CTA);
    let text_w = text_width(painter, label, font.clone());
    let spinner_w = if busy { 16.0 + 9.0 } else { 0.0 };
    let group_w = text_w + spinner_w;
    let start_x = rect.center().x - group_w * 0.5;
    if busy {
        let spinner_color = if stop {
            fg
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 150)
        };
        let spinner_center = Pos2::new(start_x + 8.0, rect.center().y);
        paint_spinner(painter, spinner_center, 16.0, spinner_color, time);
        // The moving highlight uses the button foreground (CSS border-top-color).
        let rotation = (time / 0.8).fract() as f32 * TAU;
        let a = rotation - std::f32::consts::FRAC_PI_2;
        let hi = Pos2::new(
            spinner_center.x + 7.0 * a.cos(),
            spinner_center.y + 7.0 * a.sin(),
        );
        painter.circle_filled(hi, 1.4, fg);
    }
    painter.text(
        Pos2::new(start_x + spinner_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if hovered {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}
