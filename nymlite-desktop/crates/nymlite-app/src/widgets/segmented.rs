//! Segmented control ported from `.segmented` in `styles.css`.

use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2, pos2, vec2,
};

use crate::theme;

use super::text_width;

const PAD: f32 = 3.0;
const GAP: f32 = 2.0;
const BUTTON_H: f32 = 30.0;
const TOTAL_H: f32 = BUTTON_H + PAD * 2.0 + 2.0;

pub fn segmented_size(painter: &Painter, options: &[&str]) -> Vec2 {
    let font = theme::font_semibold(13.0);
    let mut width = PAD * 2.0 + 2.0;
    for (i, label) in options.iter().enumerate() {
        width += text_width(painter, label, font.clone()) + 26.0;
        if i + 1 < options.len() {
            width += GAP;
        }
    }
    vec2(width, TOTAL_H)
}

/// Paints and interacts with a segmented control at `rect`.
/// Returns `Some(new_index)` when the selection changed.
pub fn segmented_at(
    ui: &Ui,
    id_salt: &str,
    rect: Rect,
    options: &[&str],
    selected: usize,
    accent: bool,
) -> Option<usize> {
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(10),
        theme::BG_ELEVATED,
        Stroke::new(1.0_f32, theme::LINE),
        StrokeKind::Inside,
    );

    let font = theme::font_semibold(13.0);
    let mut x = rect.left() + 1.0 + PAD;
    let button_y = rect.top() + 1.0 + PAD;
    let mut clicked = None;

    for (index, label) in options.iter().enumerate() {
        let w = text_width(painter, label, font.clone()) + 26.0;
        let seg_rect = Rect::from_min_size(pos2(x, button_y), vec2(w, BUTTON_H));
        let response = ui.interact(
            seg_rect,
            ui.make_persistent_id(("segmented", id_salt, index)),
            Sense::click(),
        );
        let active = index == selected;
        let hovered = response.hovered();
        let fill = if active {
            if accent {
                theme::ACCENT_SOFT
            } else {
                theme::SURFACE_2
            }
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(seg_rect, CornerRadius::same(theme::RADIUS_SEGMENT), fill);
        }
        if active {
            // `.segmented button.active { box-shadow: 0 1px 0 rgba(255,255,255,.04) inset }`
            let y = seg_rect.top() + 1.0;
            painter.line_segment(
                [
                    pos2(seg_rect.left() + 8.0, y),
                    pos2(seg_rect.right() - 8.0, y),
                ],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 10)),
            );
        }
        let fg = if active {
            if accent {
                theme::ACCENT_STRONG
            } else {
                theme::TEXT
            }
        } else if hovered {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        };
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            font.clone(),
            fg,
        );
        if response.clicked() && !active {
            clicked = Some(index);
        }
        if hovered {
            let _ = response.on_hover_cursor(CursorIcon::PointingHand);
        }
        x += w + GAP;
    }
    clicked
}

/// Layout helper: allocates and paints a segmented control in the current Ui.
pub fn segmented(ui: &mut Ui, id_salt: &str, options: &[&str], selected: usize) -> Option<usize> {
    let size = segmented_size(ui.painter(), options);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    segmented_at(ui, id_salt, rect, options, selected, false)
}

/// Paints the active segment background/text without interaction (used by tests
/// and future read-only summaries).
pub fn paint_segment_label(painter: &Painter, center: Pos2, label: &str, active: bool) {
    let color = if active { theme::TEXT } else { theme::TEXT_DIM };
    painter.text(
        center,
        Align2::CENTER_CENTER,
        label,
        theme::font_semibold(13.0),
        color,
    );
}
