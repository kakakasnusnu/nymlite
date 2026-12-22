//! Startup error state machine and full-window error screen.
//!
//! Shell initialization (tray window/icon creation, for example) can fail.
//! Rather than panicking or exiting silently, the app enters a retryable
//! `Failed` state and renders a dedicated screen with Retry/Quit. The state
//! machine is pure and unit-tested; `show_startup_error` paints the screen.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Ui, vec2,
};

use crate::icons::{Icon, paint_icon};
use crate::theme;
use crate::widgets::buttons::{self, ButtonStyle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupState {
    /// Not ready yet; `attempt` counts initialization tries started.
    Starting {
        attempt: u32,
    },
    Ready,
    Failed {
        attempt: u32,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupMachine {
    state: StartupState,
}

impl Default for StartupMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl StartupMachine {
    pub fn new() -> Self {
        Self {
            state: StartupState::Starting { attempt: 0 },
        }
    }

    pub fn state(&self) -> &StartupState {
        &self.state
    }

    /// True when the shell should run an initialization attempt.
    pub fn should_attempt(&self) -> bool {
        matches!(self.state, StartupState::Starting { .. })
    }

    /// Marks the start of an attempt; each retry increments the attempt count.
    pub fn start_attempt(&mut self) {
        if let StartupState::Starting { attempt } = &mut self.state {
            *attempt = attempt.saturating_add(1);
        }
    }

    pub fn succeed(&mut self) {
        self.state = StartupState::Ready;
    }

    pub fn fail(&mut self, message: impl Into<String>) -> bool {
        match &self.state {
            StartupState::Starting { attempt } => {
                let attempt = (*attempt).max(1);
                self.state = StartupState::Failed {
                    attempt,
                    message: message.into(),
                };
                true
            }
            _ => false,
        }
    }

    /// Moves a failed state back to `Starting` so the next frame retries.
    pub fn retry(&mut self) -> bool {
        match &self.state {
            StartupState::Failed { attempt, .. } => {
                self.state = StartupState::Starting { attempt: *attempt };
                true
            }
            _ => false,
        }
    }

    pub fn error(&self) -> Option<(&str, u32)> {
        match &self.state {
            StartupState::Failed { attempt, message } => Some((message.as_str(), *attempt)),
            _ => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.state == StartupState::Ready
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupErrorAction {
    None,
    Retry,
    Quit,
}

/// Paints the full-window startup failure screen. Uses the normal theme and
/// widget kit, with no app chrome or tray dependency.
pub fn show_startup_error(ctx: &egui::Context, message: &str, attempt: u32) -> StartupErrorAction {
    let mut action = StartupErrorAction::None;
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            centered(ui, |ui| {
                let width = 460.0;
                Frame::NONE
                    .fill(theme::SURFACE)
                    .stroke(Stroke::new(1.0_f32, theme::LINE_STRONG))
                    .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
                    .inner_margin(Margin::symmetric(30, 28))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    icon_rect.center(),
                                    24.0,
                                    Icon::Alert,
                                    theme::DANGER,
                                    1.8,
                                );
                                ui.label(
                                    RichText::new("NymLite couldn't start")
                                        .size(20.0)
                                        .strong()
                                        .color(theme::TEXT),
                                );
                            });
                            ui.add_space(16.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(message)
                                        .size(theme::FONT_BODY)
                                        .color(theme::TEXT_2),
                                )
                                .wrap(),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "Attempt {attempt}. Check the log under %APPDATA%\\NymLite\\logs."
                                ))
                                .size(theme::FONT_SM)
                                .color(theme::TEXT_DIM),
                            );
                            ui.add_space(22.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let retry = buttons::button(ui, "Retry", ButtonStyle::Primary);
                                if retry.clicked() {
                                    action = StartupErrorAction::Retry;
                                }
                                let quit = buttons::button(ui, "Quit", ButtonStyle::Secondary);
                                if quit.clicked() {
                                    action = StartupErrorAction::Quit;
                                }
                            });
                        });
                    });
            });
        });
    action
}

fn centered(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let available = ui.available_size();
    ui.allocate_ui_with_layout(
        available,
        Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| {
            add(ui);
        },
    );
}

// Keep the error accent color referenced even if the alert icon painter is
// refactored.
const _ERROR_ACCENT: Color32 = theme::DANGER;
const _ALIGN_REF: Align2 = Align2::CENTER_CENTER;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_error_state_machine_retries_and_recovers() {
        let mut machine = StartupMachine::new();
        assert_eq!(machine.state(), &StartupState::Starting { attempt: 0 });
        assert!(machine.should_attempt());
        assert!(machine.error().is_none());

        machine.start_attempt();
        assert_eq!(machine.state(), &StartupState::Starting { attempt: 1 });
        assert!(machine.fail("tray unavailable"));
        assert_eq!(machine.error(), Some(("tray unavailable", 1)));
        assert!(!machine.should_attempt());
        assert!(!machine.is_ready());

        // Nothing but Retry moves a failed machine forward.
        assert!(machine.retry());
        assert_eq!(machine.state(), &StartupState::Starting { attempt: 1 });
        assert!(!machine.retry());
        assert!(machine.should_attempt());

        machine.start_attempt();
        assert_eq!(machine.state(), &StartupState::Starting { attempt: 2 });
        assert!(machine.fail("still unavailable"));
        assert_eq!(machine.error(), Some(("still unavailable", 2)));

        assert!(machine.retry());
        machine.start_attempt();
        machine.succeed();
        assert_eq!(machine.state(), &StartupState::Ready);
        assert!(machine.is_ready());
        assert!(!machine.should_attempt());
        assert!(machine.error().is_none());
        assert!(!machine.fail("ignored after ready"));
        assert!(!machine.retry());
    }

    #[test]
    fn failing_mid_attempt_gets_attempt_one_not_zero() {
        let mut machine = StartupMachine::new();
        assert!(machine.fail("boom"));
        assert_eq!(machine.error(), Some(("boom", 1)));
    }
}
