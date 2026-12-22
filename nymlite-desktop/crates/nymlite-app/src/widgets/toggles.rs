//! Toggle switch ported from `.toggle` in `styles.css` (40x24).

use eframe::egui::{
    Color32, CornerRadius, CursorIcon, Response, Sense, Stroke, StrokeKind, Ui, vec2,
};

use crate::theme;

/// `.toggle`: returns the switch response; `*on` is flipped on click.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let enabled = ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 24.0), sense);
    let hovered = enabled && response.hovered();
    if response.clicked() && enabled {
        *on = !*on;
        response.mark_changed();
    }

    let painter = ui.painter();
    let (track, border) = if *on {
        (theme::ACCENT, Color32::TRANSPARENT)
    } else {
        (theme::SURFACE_3, theme::LINE_STRONG)
    };
    let (track, knob) = if enabled {
        (
            track,
            if *on {
                theme::ACCENT_INK
            } else {
                theme::TEXT_2
            },
        )
    } else {
        (
            super::disabled(track, 0.4),
            super::disabled(
                if *on {
                    theme::ACCENT_INK
                } else {
                    theme::TEXT_2
                },
                0.4,
            ),
        )
    };
    let track_rect = rect;
    painter.rect(
        track_rect,
        CornerRadius::same(theme::RADIUS_PILL),
        track,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    if hovered && !*on {
        painter.rect_stroke(
            track_rect,
            CornerRadius::same(theme::RADIUS_PILL),
            Stroke::new(1.0_f32, theme::LINE_STRONG),
            StrokeKind::Inside,
        );
    }
    let knob_x = if *on {
        rect.left() + 2.0 + 16.0 + 9.0
    } else {
        rect.left() + 2.0 + 9.0
    };
    painter.circle_filled(eframe::egui::pos2(knob_x, rect.center().y), 9.0, knob);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}
