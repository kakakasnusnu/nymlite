//! Settings screen — Phase 2 placeholder.
//!
//! Phase 4 owns the real Settings screen (mode, exit class, LAN, IPv6,
//! ad-blocking, conflict detection, bridge, lockdown, auto-connect, account).
//! The bridge already exposes the matching `Command` variants.

use eframe::egui::{self, Frame, Margin, RichText, Stroke};
use nym_vpn_lib_types::TunnelType;

use crate::app::NymLiteApp;
use crate::bridge::DaemonState;
use crate::nodes::VpnMode;
use crate::{theme, widgets};

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, _now: f64) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(theme::BG)
                .inner_margin(Margin::symmetric(32, 26)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Settings")
                    .size(theme::FONT_PAGE_TITLE)
                    .strong()
                    .color(theme::TEXT),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("Settings and onboarding arrive in Phase 4.")
                    .size(theme::FONT_BODY)
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(18.0);

            Frame::NONE
                .fill(theme::SURFACE)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(egui::CornerRadius::same(theme::RADIUS_SIDE))
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.set_max_width(560.0);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    let daemon = match app.daemon.as_ref() {
                        None => "Connecting to the VPN service…".to_owned(),
                        Some(DaemonState::Ok(info)) => {
                            format!("nym-vpnd v{} · {}", info.version, info.network)
                        }
                        Some(DaemonState::NonCompat { info, requirement }) => format!(
                            "Version mismatch: daemon {} needs {requirement}",
                            info.version
                        ),
                        Some(DaemonState::AuthDenied) => {
                            "Service refused the connection".to_owned()
                        }
                        Some(DaemonState::Down(err)) => format!("Service offline ({err})"),
                    };
                    ui.label(
                        RichText::new("VPN service")
                            .size(theme::FONT_SM)
                            .color(theme::TEXT_DIM),
                    );
                    ui.label(
                        RichText::new(daemon)
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_2),
                    );

                    if let Some(config) = app.config.as_ref() {
                        let mode = VpnMode::from_config(config);
                        let mode_label = match mode {
                            VpnMode::Wg => "WireGuard (two-hop)",
                            VpnMode::Mixnet => "Mixnet (five-hop)",
                        };
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Mode: {mode_label}"))
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT_2),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Lockdown mode: {}",
                                if config.lockdown_mode { "On" } else { "Off" }
                            ))
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_2),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Auto-connect: {}",
                                if config.auto_connect { "On" } else { "Off" }
                            ))
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_2),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "Current mode: {}",
                                match app.mode() {
                                    VpnMode::Wg => "WireGuard",
                                    VpnMode::Mixnet => "Mixnet",
                                }
                            ))
                            .size(theme::FONT_BODY)
                            .color(theme::TEXT_2),
                        );
                    }
                    let _ = (TunnelType::Wireguard, widgets::buttons::ButtonStyle::Ghost);
                });

            ui.add_space(14.0);
            ui.label(
                RichText::new(
                    "The command bridge already supports mode, LAN, IPv6, ad-blocking, \
                     conflict detection, bridge, lockdown, auto-connect and account refresh.",
                )
                .size(theme::FONT_SM)
                .color(theme::TEXT_DIM),
            );
        });
}
