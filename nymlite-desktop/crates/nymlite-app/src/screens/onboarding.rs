//! Onboarding screen, ported from `nym-vpn-app/src/screens/Onboarding.tsx`.
//!
//! Shown by the app shell while the daemon reports
//! `AccountControllerState::LoggedOut`. The user pastes a 24-word recovery
//! phrase and submits it, or follows the account links supplied by the
//! daemon's `get_account_links` RPC (create an account / sign in).
//!
//! Secret handling: the phrase lives only in the ephemeral editor buffer
//! ([`MnemonicInput`], zeroized on drop) while the user types. On submit the
//! buffer is normalized, moved into a zeroize-on-drop
//! [`crate::bridge::SecretMnemonic`] and queued as [`crate::bridge::Command::AddAccount`];
//! the bridge forwards it only to the daemon's `store_account` RPC. It is
//! never logged, printed in traces, persisted, or kept in app state after the
//! command is queued. Daemon error details are mapped to fixed codes so a
//! phrase cannot leak back through notices or errors.

use std::fmt;
use std::time::Duration;

use eframe::egui::{
    self, Align, CornerRadius, Frame, Layout, Margin, RichText, Sense, Shadow, Stroke, Ui, vec2,
};
use zeroize::Zeroize;

use crate::app::{NoticeKind, NymLiteApp};
use crate::bridge::RequestId;
use crate::icons::{Icon, paint_icon};
use crate::theme;
use crate::widgets::{
    self,
    badges::{self, BannerKind},
    buttons::{self, ButtonStyle},
};

const WORD_COUNT: usize = 24;
const BUSY_REPAINT_INTERVAL: Duration = Duration::from_millis(50);
const CARD_MAX_WIDTH: f32 = 560.0;
const CARD_PAD_X: f32 = 34.0;
const CARD_PAD_TOP: f32 = 34.0;
const CARD_PAD_BOTTOM: f32 = 30.0;

/// Ephemeral editor buffer for the recovery phrase, zeroized on drop.
pub struct MnemonicInput(String);

impl MnemonicInput {
    pub fn as_mut_string(&mut self) -> &mut String {
        &mut self.0
    }

    pub fn word_count(&self) -> usize {
        word_count(&self.0)
    }

    /// Normalizes whitespace (`words.join(' ')`, like legacy `addAccount`) and
    /// zeroizes the raw editor buffer before returning the phrase.
    pub fn take_words(&mut self) -> Option<String> {
        let normalized = normalize_phrase(&self.0);
        self.0.zeroize();
        if normalized.is_empty() {
            None
        } else {
            Some(normalized)
        }
    }
}

impl Default for MnemonicInput {
    fn default() -> Self {
        Self(String::new())
    }
}

impl fmt::Debug for MnemonicInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MnemonicInput([redacted])")
    }
}

impl Drop for MnemonicInput {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Settings-free onboarding UI state (busy flags, error text and account links
/// request bookkeeping). No recovery phrase is retained here once submitted.
pub struct OnboardingState {
    pub input: MnemonicInput,
    pub busy: bool,
    pub error: Option<String>,
    pub pending: Option<RequestId>,
    pub links_requested: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            input: MnemonicInput::default(),
            busy: false,
            error: None,
            pending: None,
            links_requested: false,
        }
    }
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn normalize_phrase(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// External-link hook corresponding to legacy `openExternal`
/// (`nym-vpn-app/src/lib/open.ts`).
///
/// TODO(Phase 5): launch the system browser (e.g. ShellExecuteW /
/// `open`/`xdg-open`) with the daemon-provided account URL. Until then the
/// click surfaces the target as an informational notice.
pub fn open_external(url: &str) -> String {
    format!("Opening links in your browser arrives in Phase 5 ({url}).")
}

fn busy_repaint_delay(busy: bool) -> Option<Duration> {
    busy.then_some(BUSY_REPAINT_INTERVAL)
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, now: f64) {
    app.ensure_account_links();

    let busy = app.account_ui.onboarding.busy;
    let error = app.account_ui.onboarding.error.clone();
    let links = app.account_ui.account_links.clone();
    let word_count = app.account_ui.onboarding.input.word_count();
    let has_words = word_count > 0;
    let mut submit = false;
    let mut clear_error = false;
    let mut open_link: Option<String> = None;

    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("onboarding-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    centered_card(ui, |ui, content_w| {
                        logo(ui);
                        ui.add_space(22.0);
                        ui.label(
                            RichText::new("Add your Nym account")
                                .size(20.0)
                                .strong()
                                .color(theme::TEXT),
                        );
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Enter the 24-word recovery phrase for your NymVPN account. It \
                                     is used on this device to derive your account credentials and \
                                     is never sent to NymLite servers.",
                                )
                                .size(theme::FONT_BODY)
                                .color(theme::TEXT_2),
                            )
                            .wrap(),
                        );
                        ui.add_space(18.0);

                        mnemonic_label(ui, word_count);
                        ui.add_space(7.0);
                        let input_response = ui
                            .add_enabled_ui(!busy, |ui| {
                                widgets::inputs::mono_text_area(
                                    ui,
                                    app.account_ui.onboarding.input.as_mut_string(),
                                    "word one two three …",
                                    content_w,
                                    118.0,
                                )
                            })
                            .inner;
                        if input_response.changed() {
                            clear_error = true;
                        }

                        if let Some(error) = error.as_deref() {
                            ui.add_space(12.0);
                            badges::banner(ui, BannerKind::Danger, Icon::Alert, None, error);
                        }

                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let label = if busy {
                                "Adding account…"
                            } else {
                                "Add account"
                            };
                            let response = buttons::button_busy(
                                ui,
                                label,
                                ButtonStyle::Primary,
                                has_words,
                                busy,
                                now,
                            );
                            if response.clicked() {
                                submit = true;
                            }
                            if word_count > 0 && word_count != WORD_COUNT && !busy {
                                ui.label(
                                    RichText::new(format!(
                                        "A recovery phrase usually has {WORD_COUNT} words."
                                    ))
                                    .size(12.5)
                                    .color(theme::TEXT_DIM),
                                );
                            }
                        });

                        if let Some(links) = links.as_ref()
                            && (!links.sign_up.trim().is_empty()
                                || !links.sign_in.trim().is_empty())
                        {
                            ui.add_space(22.0);
                            let (rule_rect, _) =
                                ui.allocate_exact_size(vec2(content_w, 1.0), Sense::hover());
                            ui.painter().line_segment(
                                [rule_rect.left_center(), rule_rect.right_center()],
                                Stroke::new(1.0_f32, theme::LINE),
                            );
                            ui.add_space(18.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    RichText::new("No account yet?")
                                        .size(12.5)
                                        .color(theme::TEXT_DIM),
                                );
                                let has_sign_up = !links.sign_up.trim().is_empty();
                                let has_sign_in = !links.sign_in.trim().is_empty();
                                if has_sign_up
                                    && buttons::link_button(ui, "Create an account").clicked()
                                {
                                    open_link = Some(links.sign_up.clone());
                                }
                                if has_sign_up && has_sign_in {
                                    ui.label(RichText::new("·").size(12.5).color(theme::TEXT_DIM));
                                }
                                if has_sign_in
                                    && buttons::link_button(ui, "Sign in to an existing one")
                                        .clicked()
                                {
                                    open_link = Some(links.sign_in.clone());
                                }
                            });
                        }

                        if !busy
                            && has_words
                            && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
                        {
                            submit = true;
                        }
                    });
                });
        });

    if clear_error && !submit {
        app.account_ui.onboarding.error = None;
    }
    if submit {
        app.submit_onboarding();
    }
    if let Some(url) = open_link {
        app.push_notice(NoticeKind::Info, open_external(&url));
    }
    // The onboarding shell returns before the app-level repaint scheduler, so
    // drive the busy spinner here while (and only while) a request is in
    // flight; settled onboarding remains idle.
    if let Some(delay) = busy_repaint_delay(app.account_ui.onboarding.busy) {
        ctx.request_repaint_after(delay);
    }
}

fn centered_card(ui: &mut Ui, add: impl FnOnce(&mut Ui, f32)) {
    let viewport_w = ui.available_width();
    let card_w = (viewport_w - 80.0).clamp(320.0, CARD_MAX_WIDTH);
    let content_w = (card_w - CARD_PAD_X * 2.0).max(200.0);
    let available_h = ui.available_height();
    ui.allocate_ui_with_layout(
        vec2(viewport_w, available_h.max(1.0)),
        Layout::top_down(Align::Center),
        |ui| {
            ui.set_width(viewport_w);
            ui.add_space(24.0);
            Frame::NONE
                .fill(theme::SURFACE)
                .stroke(Stroke::new(1.0_f32, theme::LINE))
                .corner_radius(CornerRadius::same(22))
                .inner_margin(Margin {
                    left: CARD_PAD_X as i8,
                    right: CARD_PAD_X as i8,
                    top: CARD_PAD_TOP as i8,
                    bottom: CARD_PAD_BOTTOM as i8,
                })
                .shadow(Shadow {
                    offset: [0, 12],
                    blur: 32,
                    spread: 0,
                    color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 120),
                })
                .show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    add(ui, content_w);
                });
            ui.add_space(24.0);
        },
    );
}

fn logo(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(12), theme::ACCENT_SOFT);
        paint_icon(
            ui.painter(),
            rect.center(),
            24.0,
            Icon::Shield,
            theme::ACCENT,
            1.8,
        );
        ui.label(
            RichText::new("NymLite")
                .size(22.0)
                .strong()
                .color(theme::TEXT),
        );
    });
}

fn mnemonic_label(ui: &mut Ui, words: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(
            RichText::new("Recovery phrase")
                .size(12.0)
                .strong()
                .color(theme::TEXT_2),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{words} / {WORD_COUNT} words"))
                    .size(12.0)
                    .strong()
                    .color(theme::TEXT_DIM),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_count_and_normalization_match_legacy() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("   \t\n "), 0);
        assert_eq!(word_count("one"), 1);
        assert_eq!(word_count(" one  two\tthree\nfour "), 4);
        assert_eq!(
            normalize_phrase("  one  two\tthree\nfour "),
            "one two three four"
        );
        assert_eq!(normalize_phrase("   "), "");
    }

    #[test]
    fn take_words_returns_normalized_phrase_and_zeroizes_buffer() {
        let mut input = MnemonicInput::default();
        input.as_mut_string().push_str("  alpha  beta\tgamma ");
        assert_eq!(input.word_count(), 3);
        let ptr = input.as_mut_string().as_ptr();
        let capacity = input.as_mut_string().capacity();
        assert!(capacity > 0);

        let phrase = input.take_words().expect("phrase");
        assert_eq!(phrase, "alpha beta gamma");
        assert!(
            input.as_mut_string().is_empty(),
            "editor buffer must be zeroized and cleared"
        );
        assert_eq!(input.as_mut_string().len(), 0);
        // Assert the actual backing allocation bytes were zeroed, not merely
        // that the String length was cleared.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "editor buffer backing allocation must be zeroed"
        );
        assert_eq!(input.word_count(), 0);
        assert!(input.take_words().is_none());
    }

    #[test]
    fn busy_spinner_repaints_only_while_busy() {
        assert_eq!(busy_repaint_delay(false), None);
        assert_eq!(busy_repaint_delay(true), Some(Duration::from_millis(50)));
    }

    #[test]
    fn take_words_on_whitespace_clears_buffer() {
        let mut input = MnemonicInput::default();
        input.as_mut_string().push_str("   \n\t");
        assert!(input.take_words().is_none());
        assert!(input.as_mut_string().is_empty());
    }

    #[test]
    fn mnemonic_input_debug_is_redacted() {
        let mut input = MnemonicInput::default();
        input.as_mut_string().push_str("dummy secret words");
        let debug = format!("{input:?}");
        assert!(!debug.contains("dummy"));
        assert!(debug.contains("redacted"));
    }

    #[test]
    fn external_link_placeholder_mentions_phase_five_and_target() {
        let notice = open_external("https://example.invalid/sign-up");
        assert!(notice.contains("Phase 5"));
        assert!(notice.contains("https://example.invalid/sign-up"));
    }
}
