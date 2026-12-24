//! Popover helpers: the Locations `HelpTip` (question-mark button with an
//! anchored popover) and a generic anchored popover surface.

use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Margin, Order, Pos2, Response,
    Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::theme;

/// Paints a dark popover surface (`.help-tip-pop`) anchored above `anchor`,
/// flipping below it when there is not enough room above (e.g. anchor near
/// the top bar). Horizontal position is clamped inside the screen rect.
pub fn popover_above<R>(
    ui: &Ui,
    id_salt: &str,
    anchor: Pos2,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let screen = ui.ctx().screen_rect();
    // Flip below only when above is cramped AND below has room (a short
    // screen keeps the historical above placement).
    let below = anchor.y - screen.top() < 170.0 && screen.bottom() - anchor.y > 170.0;
    let half = width / 2.0;
    let x = anchor.x.clamp(
        screen.left() + 8.0 + half,
        (screen.right() - 8.0 - half).max(screen.left() + 8.0 + half),
    );
    let (pivot, y) = if below {
        (Align2::CENTER_TOP, anchor.y + 10.0)
    } else {
        (Align2::CENTER_BOTTOM, anchor.y - 10.0)
    };
    let area = eframe::egui::Area::new(Id::new(("popover", id_salt)))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos2(x, y))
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

/// Locations `.help-tip`: 20 px "?" button; hover, keyboard focus and click
/// open the popover above it (click pins it). Escape or an outside click
/// closes it.
pub fn help_tip(ui: &mut Ui, id_salt: &str, text: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    let pinned_id = ui.make_persistent_id(("help-tip-pinned", id_salt));
    let dismissed_id = ui.make_persistent_id(("help-tip-dismissed-hover", id_salt));
    let mut pinned = ui.data(|d| d.get_temp::<bool>(pinned_id).unwrap_or(false));
    let mut dismissed_hover = ui.data(|d| d.get_temp::<bool>(dismissed_id).unwrap_or(false));

    let focused_before = response.has_focus();
    let clicked = response.clicked();
    let keyboard_toggle =
        focused_before && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
    let hovered = response.hovered();
    if !hovered {
        dismissed_hover = false;
    }
    let hover_open = hovered && !dismissed_hover;
    let mut open = pinned || focused_before || hover_open;
    let mut dismiss = false;

    if clicked || keyboard_toggle {
        if pinned || focused_before {
            // Clicking an already-open/pinned tip closes it (unpin + blur) and
            // suppresses hover until the pointer leaves.
            pinned = false;
            dismissed_hover = hovered;
            response.surrender_focus();
            open = false;
            dismiss = true;
        } else {
            pinned = true;
            dismissed_hover = false;
            response.request_focus();
            open = true;
        }
    }

    if open && ui.input(|i| i.key_pressed(Key::Escape)) {
        pinned = false;
        dismissed_hover = hovered;
        response.surrender_focus();
        open = false;
        dismiss = true;
    }
    let focused = response.has_focus() && !dismiss;

    let painter = ui.painter();
    let fill = if open {
        theme::ACCENT_SOFT
    } else if hovered || focused {
        theme::SURFACE_2
    } else {
        Color32::from_rgb(0x1c, 0x23, 0x2b)
    };
    let border = if open {
        theme::ACCENT
    } else {
        theme::LINE_STRONG
    };
    let fg = if open {
        theme::ACCENT_STRONG
    } else if hovered || focused {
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
        if any_click {
            let pointer = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
            let inside_pop = inner_rect.contains(pointer);
            if !inside_pop && !rect.contains(pointer) {
                dismiss = true;
            }
        }
    }
    if dismiss {
        pinned = false;
        dismissed_hover = hovered;
        response.surrender_focus();
    }
    ui.data_mut(|d| {
        d.insert_temp(pinned_id, pinned);
        d.insert_temp(dismissed_id, dismissed_hover);
    });

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response
}

#[cfg(test)]
mod tests {
    use eframe::egui::{
        CentralPanel, Event, Key, Modifiers, Pos2, RawInput, Rect, Shape, epaint::ClippedShape,
        vec2,
    };

    use super::*;

    fn shapes_contain(shapes: &[ClippedShape], needle: &str) -> bool {
        shapes
            .iter()
            .any(|clipped| shape_contains(&clipped.shape, needle))
    }

    fn shape_contains(shape: &Shape, needle: &str) -> bool {
        match shape {
            Shape::Text(text) => text.galley.text().contains(needle),
            Shape::Vec(shapes) => shapes.iter().any(|shape| shape_contains(shape, needle)),
            _ => false,
        }
    }

    fn run_tip(ctx: &egui::Context, events: Vec<Event>, rect: &mut Rect) -> bool {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 300.0))),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                ui.add_space(140.0);
                let response = help_tip(ui, "tip", "Help body text");
                *rect = response.rect;
            });
        });
        shapes_contain(&output.shapes, "Help body text")
    }

    fn key_event(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        }
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    fn click_at(ctx: &egui::Context, pos: Pos2, rect: &mut Rect) -> bool {
        let _ = run_tip(
            ctx,
            vec![Event::PointerMoved(pos), pointer_button(pos, true)],
            rect,
        );
        run_tip(ctx, vec![pointer_button(pos, false)], rect)
    }

    #[test]
    fn help_tip_opens_on_hover_focus_and_click_and_closes() {
        let ctx = egui::Context::default();
        let mut rect = Rect::NOTHING;
        let outside = Pos2::new(400.0, 280.0);
        assert!(!run_tip(&ctx, Vec::new(), &mut rect));
        let center = rect.center();

        // Hover opens the popover (the Area does a sizing pass first).
        run_tip(&ctx, vec![Event::PointerMoved(center)], &mut rect);
        assert!(run_tip(&ctx, vec![Event::PointerMoved(center)], &mut rect));

        // Real pointer click pins it; a second click closes it even while
        // the pointer is still over the tip.
        assert!(click_at(&ctx, center, &mut rect));
        assert!(run_tip(&ctx, vec![Event::PointerMoved(center)], &mut rect));
        assert!(!click_at(&ctx, center, &mut rect));
        assert!(!run_tip(&ctx, Vec::new(), &mut rect));

        // Leaving the tip resets hover dismissal.
        run_tip(&ctx, vec![Event::PointerMoved(outside)], &mut rect);
        assert!(!run_tip(&ctx, Vec::new(), &mut rect));

        // Escape closes a pinned tip immediately and suppresses hover until
        // the pointer leaves.
        assert!(click_at(&ctx, center, &mut rect));
        assert!(!run_tip(&ctx, vec![key_event(Key::Escape)], &mut rect));
        assert!(!run_tip(&ctx, vec![Event::PointerMoved(center)], &mut rect));
        run_tip(&ctx, vec![Event::PointerMoved(outside)], &mut rect);

        // Outside click closes a pinned tip.
        assert!(click_at(&ctx, center, &mut rect));
        assert!(run_tip(&ctx, vec![Event::PointerMoved(center)], &mut rect));
        run_tip(
            &ctx,
            vec![Event::PointerMoved(outside), pointer_button(outside, true)],
            &mut rect,
        );
        run_tip(&ctx, vec![pointer_button(outside, false)], &mut rect);
        assert!(!run_tip(&ctx, Vec::new(), &mut rect));

        // Keyboard focus (Tab) opens the popover; outside click dismisses it.
        run_tip(&ctx, vec![key_event(Key::Tab)], &mut rect);
        assert!(run_tip(&ctx, Vec::new(), &mut rect));
        run_tip(
            &ctx,
            vec![Event::PointerMoved(outside), pointer_button(outside, true)],
            &mut rect,
        );
        run_tip(&ctx, vec![pointer_button(outside, false)], &mut rect);
        assert!(!run_tip(&ctx, Vec::new(), &mut rect));
    }
}
