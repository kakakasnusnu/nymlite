//! Popover helpers: the Locations `HelpTip` (question-mark button with an
//! anchored popover) and a generic anchored popover surface.

use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Margin, Order, Pos2, Response,
    Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::theme;

/// Paints a dark popover surface (`.help-tip-pop`) anchored above `anchor`.
pub fn popover_above<R>(
    ui: &Ui,
    id_salt: &str,
    anchor: Pos2,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let area = eframe::egui::Area::new(Id::new(("popover", id_salt)))
        .order(Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos2(anchor.x, anchor.y - 10.0))
        .constrain(true);
    area.show(ui.ctx(), |ui| {
        ui.set_width(width);
        Frame::NONE
            .fill(Color32::from_rgb(0x1a, 0x23, 0x2e))
            .stroke(Stroke::new(1.0_f32, theme::LINE_STRONG))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(Margin::symmetric(13, 11))
            .show(ui, add)
            .inner
    })
    .inner
}

/// Locations `.help-tip`: 20 px "?" button; hover/focus/click opens the
/// popover above it; Escape or an outside click closes it.
pub fn help_tip(ui: &mut Ui, id_salt: &str, text: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    let open_id = ui.make_persistent_id(("help-tip-open", id_salt));
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));

    if response.clicked() {
        open = !open;
    }
    if open && ui.input(|i| i.key_pressed(Key::Escape)) {
        open = false;
    }

    let hovered = response.hovered();
    let painter = ui.painter();
    let fill = if open {
        theme::ACCENT_SOFT
    } else if hovered {
        theme::SURFACE_2
    } else {
        Color32::from_rgb(0x1c, 0x23, 0x2b)
    };
    let border = if open {
        theme::ACCENT
    } else if hovered {
        theme::LINE_STRONG
    } else {
        theme::LINE_STRONG
    };
    let fg = if open {
        theme::ACCENT_STRONG
    } else if hovered {
        theme::TEXT
    } else {
        theme::TEXT_DIM
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        "?",
        theme::font(11.0),
        fg,
    );

    if open {
        let inner = popover_above(ui, id_salt, rect.center_top(), 300.0, |ui| {
            ui.add(
                eframe::egui::Label::new(
                    eframe::egui::RichText::new(text)
                        .size(12.0)
                        .color(theme::TEXT_2),
                )
                .wrap(),
            )
            .interact(Sense::hover())
        });
        let inner_rect = inner.rect;
        // Outside click closes the popover. The button itself toggles above.
        let any_click = ui.input(|i| i.pointer.any_click());
        if any_click && !hovered {
            let pointer = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
            let inside_pop = inner_rect.contains(pointer);
            if !inside_pop && !rect.contains(pointer) {
                open = false;
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(open_id, open));

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response
}
