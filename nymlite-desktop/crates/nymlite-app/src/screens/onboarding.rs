//! Onboarding screen — Phase 2 placeholder.
//!
//! Shown by the app shell when the daemon reports `AccountControllerState::
//! LoggedOut` (legacy `App.tsx` replaces the shell with `OnboardingScreen`
//! when no account is stored). The real recovery-phrase / sign-in flow is
//! Phase 4; recovery phrases must only be sent to the daemon and never logged
//! or persisted in UI state.

use eframe::egui::{self, Align2, CornerRadius, Frame, Margin, RichText, Stroke};

use crate::app::NymLiteApp;
use crate::{theme, widgets};

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, _now: f64) {
    let account_label = match app.account {
        Some(nym_vpn_lib_types::AccountControllerState::LoggedOut) => {
            "No account is stored on this device."
        }
        Some(_) => "Account state available.",
        None => "Waiting for the VPN service…",
    };

    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(theme::BG)
                .inner_margin(Margin::symmetric(24, 24)),
        )
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.2).max(24.0));
                Frame::NONE
                    .fill(theme::SURFACE)
                    .stroke(Stroke::new(1.0_f32, theme::LINE_STRONG))
                    .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
                    .inner_margin(Margin::symmetric(28, 26))
                    .show(ui, |ui| {
                        ui.set_width(440.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("Welcome to NymLite")
                                    .size(22.0)
                                    .strong()
                                    .color(theme::TEXT),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Account onboarding (recovery phrase, create account, sign in) \
                                     arrives in Phase 4.",
                                )
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT_DIM),
                            );
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(account_label)
                                    .size(theme::FONT_SM)
                                    .color(theme::TEXT_2),
                            );
                            ui.add_space(14.0);
                            if widgets::buttons::button(
                                ui,
                                "Restart onboarding check",
                                widgets::buttons::ButtonStyle::Secondary,
                            )
                            .clicked()
                                && let Some(bridge) = app.bridge.as_ref()
                            {
                                bridge.send(crate::bridge::Command::RefreshAccount);
                            }
                        });
                    });
                let _ = (Align2::CENTER_CENTER, theme::RADIUS_PILL);
            });
        });
}
