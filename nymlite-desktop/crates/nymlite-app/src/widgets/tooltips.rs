//! Tooltip helper with the NymLite dark popover surface.

use eframe::egui::{Color32, CornerRadius, Frame, Margin, Response, RichText, Stroke, Ui};

use crate::theme;

/// Paints the tooltip body (used by `on_hover_ui` closures).
pub fn tooltip_body(ui: &mut Ui, title: Option<&str>, detail: &str) {
    ui.set_max_width(320.0);
    Frame::NONE
        .fill(theme::SURFACE_2)
        .stroke(Stroke::new(1.0_f32, theme::LINE_STRONG))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if let Some(title) = title {
                ui.label(RichText::new(title).size(12.0).strong().color(theme::TEXT));
            }
            if !detail.is_empty() {
                ui.label(RichText::new(detail).size(12.0).color(theme::TEXT_2));
            }
        });
}

/// Attaches a NymLite-styled hover tooltip to a widget response.
pub fn attach_tooltip(response: Response, text: impl Into<String>) -> Response {
    let text = text.into();
    response.on_hover_ui(|ui| {
        tooltip_body(ui, None, &text);
    })
}

/// Tooltip with a bold title line and a detail line (top-bar status pill).
pub fn attach_titled_tooltip(
    response: Response,
    title: impl Into<String>,
    detail: impl Into<String>,
) -> Response {
    let title = title.into();
    let detail = detail.into();
    response.on_hover_ui(move |ui| {
        tooltip_body(ui, Some(&title), &detail);
    })
}

/// Simple inline label tooltip helper.
pub fn tooltip_label(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).size(11.5).color(color));
}
