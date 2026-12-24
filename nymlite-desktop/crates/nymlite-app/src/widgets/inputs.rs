//! Text input / search field ported from `.input` and `.search`.

use eframe::egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Response, RichText, Sense, Stroke,
    StrokeKind, TextEdit, Ui, UiBuilder, vec2,
};

use crate::icons::{Icon, paint_icon};
use crate::theme;

fn input_frame(
    ui: &mut Ui,
    width: f32,
    height: f32,
    left_pad: i8,
    pad_y: i8,
    add: impl FnOnce(&mut Ui) -> Response,
) -> (Response, Response) {
    let size = vec2(width, height);
    let inner = ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        let frame = Frame::NONE
            .fill(theme::BG_ELEVATED)
            .stroke(Stroke::new(1.0_f32, theme::LINE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin {
                left: left_pad,
                right: 12,
                top: pad_y,
                bottom: pad_y,
            })
            .show(ui, add);
        (frame.response, frame.inner)
    });
    let response = inner.response;
    let edit = inner.inner.1;
    if edit.has_focus() {
        // `.input:focus { border-color: rgba(20, 231, 111, 0.5) }`
        ui.painter().rect_stroke(
            response.rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(20, 231, 111, 128)),
            StrokeKind::Inside,
        );
    }
    (response, edit)
}

/// `.input` single-line text field (36 px tall).
pub fn text_input(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let (response, _edit) = input_frame(ui, width, 36.0, 12, 6, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .frame(false)
                .hint_text(RichText::new(hint).color(theme::TEXT_DIM))
                .desired_width((width - 24.0).max(20.0))
                .font(theme::font(theme::FONT_BODY)),
        )
    });
    response
}

/// `.search` field: `.input` with the magnifier icon over the left padding
/// and, while it holds text, a × button at the right end that clears the
/// query in one click (focus returns to the field).
pub fn search_input(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let clear_w = if value.is_empty() { 0.0 } else { 26.0 };
    let (response, edit) = input_frame(ui, width, 36.0, 36, 6, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .frame(false)
                .hint_text(RichText::new(hint).color(theme::TEXT_DIM))
                .desired_width((width - 48.0 - clear_w).max(20.0))
                .font(theme::font(theme::FONT_BODY)),
        )
    });
    let rect = response.rect;
    paint_icon(
        ui.painter(),
        Pos2::new(rect.left() + 20.0, rect.center().y),
        16.0,
        Icon::Search,
        theme::TEXT_DIM,
        1.8,
    );
    if !value.is_empty() {
        let btn_rect = eframe::egui::Rect::from_center_size(
            Pos2::new(rect.right() - 23.0, rect.center().y),
            vec2(22.0, 22.0),
        );
        let btn = ui.interact(btn_rect, ui.id().with("search-clear"), Sense::click());
        let painter = ui.painter();
        if btn.hovered() {
            painter.rect_filled(btn_rect, CornerRadius::same(6), theme::SURFACE_2);
            ui.ctx()
                .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        let c = btn_rect.center();
        let s = 4.0;
        let col = if btn.hovered() {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        };
        painter.line_segment(
            [Pos2::new(c.x - s, c.y - s), Pos2::new(c.x + s, c.y + s)],
            Stroke::new(1.6_f32, col),
        );
        painter.line_segment(
            [Pos2::new(c.x - s, c.y + s), Pos2::new(c.x + s, c.y - s)],
            Stroke::new(1.6_f32, col),
        );
        let btn = crate::widgets::tooltips::attach_tooltip(btn, "Clear search");
        if btn.clicked() {
            value.clear();
            edit.request_focus();
        }
    }
    if ui.is_enabled() {
        response.on_hover_cursor(eframe::egui::CursorIcon::Text)
    } else {
        response
    }
}

/// `textarea.input`: multiline field (caller supplies the height).
pub fn text_area(ui: &mut Ui, value: &mut String, hint: &str, width: f32, height: f32) -> Response {
    let (response, _edit) = input_frame(ui, width, height, 12, 12, |ui| {
        ui.add(
            TextEdit::multiline(value)
                .frame(false)
                .hint_text(RichText::new(hint).color(theme::TEXT_DIM))
                .desired_width((width - 24.0).max(20.0))
                .desired_rows(4)
                .font(theme::font(theme::FONT_BODY)),
        )
    });
    response
}

/// `textarea.input` with the legacy monospace styling (onboarding recovery
/// phrase). The caller owns the buffer and its zeroization.
pub fn mono_text_area(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    height: f32,
) -> Response {
    let (_frame_response, edit_response) = input_frame(ui, width, height, 12, 12, |ui| {
        ui.add(
            TextEdit::multiline(value)
                .frame(false)
                .hint_text(
                    RichText::new(hint)
                        .monospace()
                        .size(13.0)
                        .color(theme::TEXT_DIM),
                )
                .desired_width((width - 24.0).max(20.0))
                .desired_rows(5)
                .font(theme::mono(13.0)),
        )
    });
    // Return the editor response so callers can observe `.changed()`.
    edit_response
}

/// Small helper for popovers/overlays: allocates an isolated child Ui.
pub fn child_ui_at<R>(
    ui: &mut Ui,
    rect: eframe::egui::Rect,
    layout: Layout,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(layout), add)
        .inner
}

/// Paints a focus ring around `rect` (legacy `:focus-visible` 2px accent).
pub fn paint_focus_ring(painter: &eframe::egui::Painter, rect: eframe::egui::Rect) {
    painter.rect_stroke(
        rect.expand(2.0),
        CornerRadius::same(8),
        Stroke::new(2.0_f32, theme::ACCENT),
        StrokeKind::Outside,
    );
    let _ = vec2(0.0, 0.0);
    let _ = Sense::hover();
}
