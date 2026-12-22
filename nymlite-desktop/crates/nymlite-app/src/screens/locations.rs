//! Locations screen — Phase 2 placeholder.
//!
//! Phase 3 owns the full legacy `Locations.tsx` port (map + list, search,
//! class filters, region accordions, staged drafts + Apply bar). For now the
//! screen shows the current hop/selection and links back to Connect so the
//! entry/exit route cards and map markers have a working destination.

use eframe::egui::{self, Frame, Margin, RichText, Stroke};
use nym_vpn_lib_types::ExitPoint;

use crate::app::{NymLiteApp, Screen};
use crate::nodes::{self, Hop, NodeView, VpnMode};
use crate::{theme, widgets};

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, _now: f64) {
    let mut picked_hop: Option<Hop> = None;
    let mut back = false;

    // Copy everything needed for the read-only summary before the UI closure.
    let summary = app.config.as_ref().map(|config| {
        let mode = VpnMode::from_config(config);
        let entry_gw = mode.gateway_type(Hop::Entry);
        let exit_gw = mode.gateway_type(Hop::Exit);
        let entry = nodes::resolve_entry(&config.entry_point, app.gateways_for(entry_gw));
        let exit = nodes::resolve_exit(&config.exit_point, app.gateways_for(exit_gw));
        let pair = |view: &NodeView<'_>| (view.title.clone(), view.detail.clone());
        (
            pair(&entry),
            pair(&exit),
            matches!(config.exit_point, ExitPoint::Gateway { .. }),
            mode,
        )
    });
    let current_hop = app.locations_hop;

    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(theme::BG)
                .inner_margin(Margin::symmetric(32, 26)),
        )
        .show(ctx, |ui| {
            if widgets::buttons::small_button(
                ui,
                "← Back to Connect",
                widgets::buttons::ButtonStyle::Ghost,
            )
            .clicked()
            {
                back = true;
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new("Locations")
                    .size(theme::FONT_PAGE_TITLE)
                    .strong()
                    .color(theme::TEXT),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("Entry and exit gateway selection lands in Phase 3.")
                    .size(theme::FONT_BODY)
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(18.0);

            ui.label(
                RichText::new("Choose hop")
                    .size(theme::FONT_SM)
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(4.0);
            let selected = match current_hop {
                Hop::Entry => 0,
                Hop::Exit => 1,
            };
            if let Some(index) =
                widgets::segmented::segmented(ui, "locations-hop", &["Entry", "Exit"], selected)
            {
                picked_hop = Some(if index == 0 { Hop::Entry } else { Hop::Exit });
            }
            ui.add_space(16.0);

            Frame::NONE
                .fill(theme::SURFACE)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(egui::CornerRadius::same(theme::RADIUS_SIDE))
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.set_width(520.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if let Some((entry, exit, exit_explicit, mode)) = &summary {
                        let mode_label = match mode {
                            VpnMode::Wg => "WireGuard",
                            VpnMode::Mixnet => "Mixnet",
                        };
                        ui.label(
                            RichText::new(format!("Current mode: {mode_label}"))
                                .size(theme::FONT_SM)
                                .color(theme::TEXT_DIM),
                        );
                        ui.label(
                            RichText::new(format!("Entry: {} — {}", entry.0, entry.1))
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT),
                        );
                        ui.label(
                            RichText::new(format!("Exit: {} — {}", exit.0, exit.1))
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT),
                        );
                        if *exit_explicit {
                            ui.label(
                                RichText::new("Exit is pinned to a specific gateway.")
                                    .size(theme::FONT_SM)
                                    .color(theme::TEXT_DIM),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new("Waiting for the VPN service configuration…")
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT_DIM),
                        );
                    }
                });

            ui.add_space(14.0);
            ui.label(
                RichText::new(
                    "Click a route card or a map marker on Connect to come back here \
                     for that hop. Map + list, search, class filters, region selection and \
                     staged Apply semantics are Phase 3.",
                )
                .size(theme::FONT_SM)
                .color(theme::TEXT_DIM),
            );
        });

    if let Some(hop) = picked_hop {
        app.locations_hop = hop;
    }
    if back {
        app.screen = Screen::Connect;
    }
}
