//! Settings screen, ported from `nym-vpn-app/src/screens/Settings.tsx`.
//!
//! Every control drives the daemon through the Phase 2 command bridge; the UI
//! applies legacy optimistic updates and rolls back on RPC failure. The screen
//! composes the widget kit (cards, toggles, segmented controls, small buttons,
//! badges, tooltips) and preserves the legacy three-card layout:
//!
//! - Connection: VPN mode, default exit class, Allow LAN, Enable IPv6, ad
//!   blocking, conflict detection and bridge mode.
//! - Startup: Launch with Windows (HKCU Run, shell), Connect on startup
//!   (daemon `auto_connect`) and Lockdown (daemon-enforced `lockdown_mode`).
//! - Account: status badge, Refresh, Account ID + Copy, Traffic, Forget device.
//! - About: app version, daemon version/network and the GPLv3 blurb.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, vec2,
};
use nym_vpn_lib_types::{
    AccountControllerErrorStateReason, AccountControllerState, BridgeMode, ExitPoint,
    NymVpnSubscriptionKind, NymVpnSubscriptionStatus, VpnAccountSummary, VpnServiceConfig,
};

use crate::app::{NoticeKind, NymLiteApp};
use crate::bridge::{DaemonState, ExitClass};
use crate::icons::{Icon, paint_icon};
use crate::nodes::{self, VpnMode};
use crate::theme;
use crate::widgets::{
    self,
    badges::{self, BadgeTone, BannerKind},
    buttons::{self, ButtonStyle},
    segmented, toggles, tooltips,
};

const GRID_MAX_WIDTH: f32 = 820.0;
const CARD_PAD_X: f32 = 18.0;
const COPY_FEEDBACK: Duration = Duration::from_millis(1500);

const VPN_MODE_OPTIONS: [&str; 2] = ["WireGuard", "Mixnet"];
const EXIT_CLASS_OPTIONS: [&str; 3] = ["Any", "Residential", "Datacenter"];
const BRIDGE_MODE_OPTIONS: [&str; 3] = ["Off", "Auto", "On"];

/// Ephemeral Settings-only UI state (confirmation step, transient copy label).
pub struct SettingsUiState {
    pub confirm_forget: bool,
    pub copy_label: &'static str,
    pub copy_until: Option<Instant>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            confirm_forget: false,
            copy_label: "Copy",
            copy_until: None,
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    config: VpnServiceConfig,
    account_state: Option<AccountControllerState>,
    account_id: Option<String>,
    account_summary: Option<VpnAccountSummary>,
    exit_class_pref: ExitClass,
    account_refreshing: bool,
    forget_busy: bool,
    confirm_forget: bool,
    copy_label: &'static str,
    daemon: Option<DaemonState>,
    launch_with_windows: bool,
}

enum Action {
    SetMode(VpnMode),
    SelectExitClass(ExitClass),
    SetAllowLan(bool),
    SetDisableIpv6(bool),
    SetAdBlocking(bool),
    SetConflictDetection(bool),
    SetBridgeMode(BridgeMode),
    SetLockdownMode(bool),
    SetAutoConnect(bool),
    SetLaunchWithWindows(bool),
    RefreshAccount,
    CopyAccountId(String),
    StartForget,
    ConfirmForget,
    CancelForget,
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, _now: f64) {
    app.ensure_account_details();

    if let Some(until) = app.account_ui.settings_ui.copy_until
        && Instant::now() >= until
    {
        app.account_ui.settings_ui.copy_label = "Copy";
        app.account_ui.settings_ui.copy_until = None;
    }

    let Some(config) = app.config.as_ref().map(|config| config.as_ref().clone()) else {
        render_unavailable(ctx);
        return;
    };

    let snapshot = Snapshot {
        config,
        account_state: app.account.clone(),
        account_id: app.account_ui.account_id.clone(),
        account_summary: app.account_ui.account_summary.clone(),
        exit_class_pref: app.exit_class_pref,
        account_refreshing: app.account_ui.account_refreshing,
        forget_busy: app.account_ui.forget_busy,
        confirm_forget: app.account_ui.settings_ui.confirm_forget,
        copy_label: app.account_ui.settings_ui.copy_label,
        daemon: app.daemon.clone(),
        launch_with_windows: crate::shell::launch_on_startup(),
    };
    let mut actions: Vec<Action> = Vec::new();

    egui::CentralPanel::default()
        .frame(
            Frame::NONE
                .fill(theme::BG)
                .inner_margin(Margin::symmetric(32, 26)),
        )
        .show(ctx, |ui| {
            widget_scroll(ui, |ui| {
                let grid_w = ui.available_width().min(GRID_MAX_WIDTH);
                ui.allocate_ui_with_layout(vec2(grid_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(grid_w);
                    page_head(ui);
                    connection_card(ui, grid_w, &snapshot, &mut actions);
                    ui.add_space(18.0);
                    startup_card(ui, grid_w, &snapshot, &mut actions);
                    ui.add_space(18.0);
                    account_card(ui, grid_w, &snapshot, &mut actions);
                    ui.add_space(18.0);
                    about_card(ui, grid_w, &snapshot);
                });
            });
        });

    for action in actions {
        match action {
            Action::SetMode(mode) => app.set_mode(mode),
            Action::SelectExitClass(pref) => app.select_exit_class(pref),
            Action::SetAllowLan(value) => app.set_allow_lan(value),
            Action::SetDisableIpv6(value) => app.set_disable_ipv6(value),
            Action::SetAdBlocking(value) => app.set_ad_blocking(value),
            Action::SetConflictDetection(value) => app.set_conflict_detection(value),
            Action::SetBridgeMode(mode) => app.set_bridge_mode(mode),
            Action::SetLockdownMode(value) => app.set_lockdown_mode(value),
            Action::SetAutoConnect(value) => app.set_auto_connect(value),
            Action::SetLaunchWithWindows(value) => {
                if let Err(err) = crate::shell::set_launch_on_startup(value) {
                    app.push_notice(NoticeKind::Danger, err);
                }
            }
            Action::RefreshAccount => app.refresh_account(),
            Action::CopyAccountId(text) => {
                ctx.copy_text(text);
                app.account_ui.settings_ui.copy_label = "Copied";
                app.account_ui.settings_ui.copy_until = Some(Instant::now() + COPY_FEEDBACK);
            }
            Action::StartForget => app.account_ui.settings_ui.confirm_forget = true,
            Action::ConfirmForget => app.forget_account(),
            Action::CancelForget => app.account_ui.settings_ui.confirm_forget = false,
        }
    }

    if let Some(until) = app.account_ui.settings_ui.copy_until {
        let now = Instant::now();
        if until > now {
            ctx.request_repaint_after(until - now);
        } else {
            app.account_ui.settings_ui.copy_label = "Copy";
            app.account_ui.settings_ui.copy_until = None;
        }
    }
}

fn render_unavailable(ctx: &egui::Context) {
    egui::CentralPanel::default()
        .frame(
            Frame::NONE
                .fill(theme::BG)
                .inner_margin(Margin::symmetric(32, 26)),
        )
        .show(ctx, |ui| {
            widget_scroll(ui, |ui| {
                let grid_w = ui.available_width().min(GRID_MAX_WIDTH);
                ui.allocate_ui_with_layout(vec2(grid_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(grid_w);
                    page_head(ui);
                    badges::banner(
                        ui,
                        BannerKind::Warn,
                        Icon::Alert,
                        None,
                        "Settings are unavailable until the VPN service is reachable.",
                    );
                });
            });
        });
}

fn widget_scroll(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("settings-scroll")
        .auto_shrink([false, false])
        .show(ui, add);
}

fn page_head(ui: &mut Ui) {
    ui.label(
        RichText::new("Settings")
            .size(theme::FONT_PAGE_TITLE)
            .strong()
            .color(theme::TEXT),
    );
    ui.add_space(2.0);
    ui.label(
        RichText::new("Connection behaviour, defaults and account.")
            .size(theme::FONT_BODY)
            .color(theme::TEXT_DIM),
    );
    ui.add_space(18.0);
}

fn card(ui: &mut Ui, title: &str, width: f32, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0_f32, theme::LINE))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            Frame::NONE
                .inner_margin(Margin {
                    left: CARD_PAD_X as i8,
                    right: CARD_PAD_X as i8,
                    top: 14,
                    bottom: 10,
                })
                .show(ui, |ui| {
                    ui.set_width((width - CARD_PAD_X * 2.0).max(0.0));
                    ui.label(
                        RichText::new(title.to_uppercase())
                            .size(11.5)
                            .strong()
                            .color(theme::TEXT_DIM),
                    );
                });
            add(ui);
        });
}

fn row(
    ui: &mut Ui,
    width: f32,
    control_w: f32,
    add_text: impl FnOnce(&mut Ui),
    add_control: impl FnOnce(&mut Ui),
) {
    let content_w = (width - CARD_PAD_X * 2.0).max(0.0);
    Frame::NONE
        .inner_margin(Margin {
            left: CARD_PAD_X as i8,
            right: CARD_PAD_X as i8,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(content_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let (line_rect, _) = ui.allocate_exact_size(vec2(content_w, 1.0), Sense::hover());
            ui.painter().line_segment(
                [line_rect.left_center(), line_rect.right_center()],
                Stroke::new(1.0_f32, theme::LINE),
            );
            Frame::NONE
                .inner_margin(Margin::symmetric(0, 13))
                .show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        let text_w = if control_w > 0.0 {
                            (content_w - control_w - 16.0).max(80.0)
                        } else {
                            content_w
                        };
                        ui.allocate_ui_with_layout(
                            vec2(text_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(text_w);
                                add_text(ui);
                            },
                        );
                        if control_w > 0.0 {
                            ui.allocate_ui_with_layout(
                                vec2(control_w, 0.0),
                                Layout::top_down(Align::Max),
                                |ui| {
                                    ui.set_width(control_w);
                                    add_control(ui);
                                },
                            );
                        }
                    });
                });
        });
}

fn row_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).strong().color(theme::TEXT));
}

fn row_desc(ui: &mut Ui, text: &str) {
    ui.add_space(1.0);
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(theme::TEXT_DIM)).wrap());
}

fn row_label_with_badge(ui: &mut Ui, icon: Icon, label: &str, badge: Option<(String, BadgeTone)>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
        paint_icon(ui.painter(), rect.center(), 15.0, icon, theme::TEXT_2, 1.6);
        ui.label(RichText::new(label).size(13.5).strong().color(theme::TEXT));
        if let Some((text, tone)) = badge {
            let _ = badges::badge(ui, &text, tone);
        }
    });
}

fn toggle_control(ui: &mut Ui, value: bool, title: &str, tooltip: &str) -> Option<bool> {
    let mut current = value;
    let response = toggles::toggle(ui, &mut current);
    let changed = response.changed();
    let _ = tooltips::attach_titled_tooltip(response, title, tooltip);
    changed.then_some(current)
}

fn segmented_control(
    ui: &mut Ui,
    id_salt: &str,
    options: &[&str],
    selected: usize,
    accent: bool,
    tooltip: &str,
) -> Option<usize> {
    let size = segmented::segmented_size(ui.painter(), options);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let _ = tooltips::attach_tooltip(response, tooltip);
    segmented::segmented_at(ui, id_salt, rect, options, selected, accent)
}

fn segmented_width(ui: &Ui, options: &[&str]) -> f32 {
    segmented::segmented_size(ui.painter(), options).x
}

fn small_btn_width(ui: &Ui, label: &str) -> f32 {
    widgets::text_width(ui.painter(), label, theme::font(12.5)) + 26.0
}

fn connection_card(ui: &mut Ui, width: f32, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    let config = &snapshot.config;
    card(ui, "Connection", width, |ui| {
        // VPN mode
        let mode = VpnMode::from_config(config);
        let mode_index = if mode == VpnMode::Wg { 0 } else { 1 };
        let ctrl_w = segmented_width(ui, &VPN_MODE_OPTIONS);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "VPN mode");
                row_desc(
                    ui,
                    "WireGuard is fast two-hop; mixnet adds layered encryption and \
                     metadata protection.",
                );
            },
            |ui| {
                if let Some(index) = segmented_control(
                    ui,
                    "settings-vpn-mode",
                    &VPN_MODE_OPTIONS,
                    mode_index,
                    false,
                    "Choose how traffic is routed through the Nym network.",
                ) {
                    let picked = if index == 0 {
                        VpnMode::Wg
                    } else {
                        VpnMode::Mixnet
                    };
                    if picked != mode {
                        actions.push(Action::SetMode(picked));
                    }
                }
            },
        );

        // Default exit class
        let ctrl_w = segmented_width(ui, &EXIT_CLASS_OPTIONS);
        let selected = exit_class_index(snapshot.exit_class_pref);
        let overridden = exit_class_note(&config.exit_point);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "Default exit class");
                row_desc(
                    ui,
                    "Applied to automatic exit selection (Automatic, country or region). \
                     Pinning a specific gateway overrides it. Changes apply from your \
                     next connection.",
                );
                if let Some(note) = overridden {
                    ui.add_space(4.0);
                    ui.label(RichText::new(note).size(12.0).color(theme::WARN));
                }
            },
            |ui| {
                if let Some(index) = segmented_control(
                    ui,
                    "settings-exit-class",
                    &EXIT_CLASS_OPTIONS,
                    selected,
                    true,
                    "Filter automatic exits by gateway class. Pinned gateways ignore it.",
                ) {
                    let picked = exit_class_from_index(index);
                    if picked != snapshot.exit_class_pref {
                        actions.push(Action::SelectExitClass(picked));
                    }
                }
            },
        );

        // Allow LAN
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Allow LAN");
                row_desc(
                    ui,
                    "Let devices on your local network reach this machine while connected.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.allow_lan,
                    "Allow LAN",
                    "Let devices on your local network reach this machine while connected.",
                ) {
                    actions.push(Action::SetAllowLan(value));
                }
            },
        );

        // Enable IPv6 (stored as disable_ipv6)
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Enable IPv6");
                row_desc(
                    ui,
                    "Route IPv6 traffic through the tunnel. Disable if your network does not \
                     support it.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    !config.disable_ipv6,
                    "Enable IPv6",
                    "Route IPv6 traffic through the tunnel. Disable if your network does not support it.",
                ) {
                    actions.push(Action::SetDisableIpv6(!value));
                }
            },
        );

        // Ad blocking
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Ad blocking");
                row_desc(
                    ui,
                    "Block known ad and tracker domains through DNS while connected.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.enable_ad_blocking,
                    "Ad blocking",
                    "Block known ad and tracker domains through DNS while connected.",
                ) {
                    actions.push(Action::SetAdBlocking(value));
                }
            },
        );

        // Conflict detection
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Conflict detection");
                row_desc(
                    ui,
                    "Warn when another VPN, firewall or DNS interceptor is detected.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.enable_conflict_detection,
                    "Conflict detection",
                    "Warn when another VPN, firewall or DNS interceptor is detected.",
                ) {
                    actions.push(Action::SetConflictDetection(value));
                }
            },
        );

        // Bridge mode
        let ctrl_w = segmented_width(ui, &BRIDGE_MODE_OPTIONS);
        let selected = bridge_mode_index(config.bridge_mode);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "Bridge mode");
                row_desc(
                    ui,
                    "Route the entry connection through a bridge to get around censorship. \
                     Auto uses a bridge only when needed.",
                );
            },
            |ui| {
                if let Some(index) = segmented_control(
                    ui,
                    "settings-bridge-mode",
                    &BRIDGE_MODE_OPTIONS,
                    selected,
                    false,
                    "Route the entry connection through a bridge. Auto tries plain connections first.",
                ) {
                    let picked = bridge_mode_from_index(index);
                    if picked != config.bridge_mode {
                        actions.push(Action::SetBridgeMode(picked));
                    }
                }
            },
        );
    });
}

/// Mullvad-style Startup surface: OS autostart in the per-user Run key,
/// daemon auto-connect and daemon-enforced lockdown.
fn startup_card(ui: &mut Ui, width: f32, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    let config = &snapshot.config;
    card(ui, "Startup", width, |ui| {
        // Launch with Windows (HKCU Run key, handled by the shell module)
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Launch with Windows");
                row_desc(
                    ui,
                    "Start NymLite automatically when you sign in to Windows. This uses \
                     the current user's startup apps and can be removed at any time.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    snapshot.launch_with_windows,
                    "Launch with Windows",
                    "Start NymLite automatically when you sign in to Windows.",
                ) {
                    actions.push(Action::SetLaunchWithWindows(value));
                }
            },
        );

        // Connect on startup (daemon auto_connect)
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Connect on startup");
                row_desc(
                    ui,
                    "Connect the tunnel automatically when the VPN service starts.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.auto_connect,
                    "Connect on startup",
                    "Connect the tunnel automatically when the VPN service starts or an account is added.",
                ) {
                    actions.push(Action::SetAutoConnect(value));
                }
            },
        );

        // Lockdown (daemon-enforced kill switch, including before the UI starts)
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Lockdown");
                row_desc(
                    ui,
                    "Block all non-tunnel traffic whenever the VPN is disconnected, including \
                     while NymLite is not running. When off, traffic uses your normal \
                     connection while disconnected.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.lockdown_mode,
                    "Lockdown",
                    "Kill switch: block all non-tunnel traffic whenever the VPN is disconnected. \
                     Enforced by the VPN service, so it stays active during startup and while \
                     the app is closed.",
                ) {
                    actions.push(Action::SetLockdownMode(value));
                }
            },
        );
    });
}

fn account_card(ui: &mut Ui, width: f32, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    card(ui, "Account", width, |ui| {
        // Status
        let (state_text, state_tone) = account_state_info(snapshot.account_state.as_ref());
        let desc = account_desc(snapshot.account_summary.as_ref());
        let refresh_w = small_btn_width(ui, "Refresh");
        row(
            ui,
            width,
            refresh_w,
            |ui| {
                row_label_with_badge(ui, Icon::Shield, "Status", Some((state_text, state_tone)));
                row_desc(ui, &desc);
            },
            |ui| {
                let response = ui
                    .add_enabled_ui(!snapshot.account_refreshing, |ui| {
                        buttons::small_button(ui, "Refresh", ButtonStyle::Secondary)
                    })
                    .inner;
                let response = tooltips::attach_tooltip(
                    response,
                    "Reload the account state and traffic usage from the VPN service.",
                );
                if response.clicked() {
                    actions.push(Action::RefreshAccount);
                }
            },
        );

        // Account ID
        let account_addr = snapshot.account_id.clone().or_else(|| {
            snapshot
                .account_summary
                .as_ref()
                .map(|s| s.account_addr.clone())
        });
        let copy_w = ["Copy", "Copied", "Copy failed"]
            .iter()
            .map(|label| small_btn_width(ui, label))
            .fold(0.0_f32, f32::max);
        row(
            ui,
            width,
            copy_w,
            |ui| {
                row_label_with_badge(ui, Icon::Info, "Account ID", None);
                ui.add_space(1.0);
                match account_addr.as_deref() {
                    Some(addr) => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(addr)
                                    .size(12.5)
                                    .monospace()
                                    .color(theme::TEXT_DIM),
                            )
                            .selectable(true)
                            .wrap(),
                        );
                    }
                    None => row_desc(ui, "Not available yet."),
                }
            },
            |ui| {
                let response = ui
                    .add_enabled_ui(account_addr.is_some(), |ui| {
                        buttons::small_button(ui, snapshot.copy_label, ButtonStyle::Secondary)
                    })
                    .inner;
                let response =
                    tooltips::attach_tooltip(response, "Copy the account ID to the clipboard.");
                if response.clicked()
                    && let Some(addr) = account_addr.clone()
                {
                    actions.push(Action::CopyAccountId(addr));
                }
            },
        );

        // Traffic
        if let Some(summary) = snapshot.account_summary.as_ref() {
            let traffic = traffic_text(summary);
            row(
                ui,
                width,
                0.0,
                |ui| {
                    row_label(ui, "Traffic");
                    row_desc(ui, &traffic);
                },
                |_ui| {},
            );
        }

        // Forget device
        let forget_w = small_btn_width(ui, "Forget");
        let confirm_group_w = small_btn_width(ui, "Confirm") + 6.0 + small_btn_width(ui, "Cancel");
        let ctrl_w = forget_w.max(confirm_group_w);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "Forget this device");
                row_desc(
                    ui,
                    "Removes the stored account from this device. You can add it again \
                     with your 24-word recovery phrase.",
                );
            },
            |ui| {
                if snapshot.confirm_forget {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let confirm = ui
                            .add_enabled_ui(!snapshot.forget_busy, |ui| {
                                buttons::small_button(ui, "Confirm", ButtonStyle::Danger)
                            })
                            .inner;
                        let confirm = tooltips::attach_tooltip(
                            confirm,
                            "Remove the stored account from this device.",
                        );
                        if confirm.clicked() {
                            actions.push(Action::ConfirmForget);
                        }
                        let cancel = buttons::small_button(ui, "Cancel", ButtonStyle::Ghost);
                        if cancel.clicked() {
                            actions.push(Action::CancelForget);
                        }
                    });
                } else {
                    let forget = ui
                        .add_enabled_ui(!snapshot.forget_busy, |ui| {
                            buttons::small_button(ui, "Forget", ButtonStyle::Danger)
                        })
                        .inner;
                    let forget = tooltips::attach_tooltip(
                        forget,
                        "Remove the stored account from this device. You can add it again with your recovery phrase.",
                    );
                    if forget.clicked() {
                        actions.push(Action::StartForget);
                    }
                }
            },
        );
    });
}

fn about_card(ui: &mut Ui, width: f32, snapshot: &Snapshot) {
    let app_version = env!("CARGO_PKG_VERSION");
    let daemon = daemon_text(snapshot.daemon.as_ref());
    card(ui, "About", width, |ui| {
        row(
            ui,
            width,
            0.0,
            |ui| {
                kv_row(ui, "NymLite", &format!("v{app_version}"));
                ui.add_space(4.0);
                kv_row(ui, "VPN service", &daemon);
            },
            |_ui| {},
        );
        row(
            ui,
            width,
            0.0,
            |ui| {
                row_desc(
                    ui,
                    "NymLite is an independent, minimal desktop client for the NymVPN network \
                     built on the open-source nym-vpn-client code. It is licensed under the \
                     GNU GPL v3. NymVPN is a trademark of its respective owner.",
                );
            },
            |_ui| {},
        );
    });
}

fn kv_row(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(label).size(12.5).color(theme::TEXT_DIM));
        ui.label(
            RichText::new(value)
                .size(12.5)
                .strong()
                .color(theme::TEXT_2),
        );
    });
}

// ── pure formatting helpers ─────────────────────────────────────────────────

fn exit_class_index(pref: ExitClass) -> usize {
    match pref {
        ExitClass::Any => 0,
        ExitClass::Residential => 1,
        ExitClass::Datacenter => 2,
    }
}

fn exit_class_from_index(index: usize) -> ExitClass {
    match index {
        1 => ExitClass::Residential,
        2 => ExitClass::Datacenter,
        _ => ExitClass::Any,
    }
}

fn bridge_mode_index(mode: BridgeMode) -> usize {
    match mode {
        BridgeMode::Off => 0,
        BridgeMode::Auto => 1,
        BridgeMode::On => 2,
    }
}

fn bridge_mode_from_index(index: usize) -> BridgeMode {
    match index {
        1 => BridgeMode::Auto,
        2 => BridgeMode::On,
        _ => BridgeMode::Off,
    }
}

/// Legacy `exitIsApplied` note: shown when a pinned/random exit overrides the
/// saved automatic exit-class preference.
fn exit_class_note(exit: &ExitPoint) -> Option<&'static str> {
    if nodes::exit_uses_class_filter(exit) {
        None
    } else {
        Some("Currently overridden by a pinned or random exit.")
    }
}

fn account_state_info(state: Option<&AccountControllerState>) -> (String, BadgeTone) {
    match state {
        None => ("Unknown".to_owned(), BadgeTone::Warn),
        Some(AccountControllerState::ReadyToConnect) => {
            ("Active".to_owned(), BadgeTone::Residential)
        }
        Some(AccountControllerState::Syncing) => ("Syncing…".to_owned(), BadgeTone::Warn),
        Some(AccountControllerState::PendingSubscription) => {
            ("Activating plan…".to_owned(), BadgeTone::Warn)
        }
        Some(AccountControllerState::Offline) => ("Offline".to_owned(), BadgeTone::Danger),
        Some(AccountControllerState::LoggedOut) => ("Logged out".to_owned(), BadgeTone::Danger),
        Some(AccountControllerState::Decentralised) => {
            ("Decentralised account".to_owned(), BadgeTone::Danger)
        }
        Some(AccountControllerState::Error(reason)) => {
            (account_error_text(reason), BadgeTone::Danger)
        }
    }
}

fn account_error_text(reason: &AccountControllerErrorStateReason) -> String {
    match reason {
        AccountControllerErrorStateReason::BandwidthExceeded { .. } => {
            "This account has used all of its bandwidth.".to_owned()
        }
        AccountControllerErrorStateReason::AccountStatusNotActive { .. } => {
            "This account is not active. Check your plan at nym.com.".to_owned()
        }
        AccountControllerErrorStateReason::InactiveSubscription => {
            "This account has no active plan.".to_owned()
        }
        AccountControllerErrorStateReason::MaxDeviceReached => {
            "This account has reached its device limit.".to_owned()
        }
        // Match legacy `friendlyError` for internal-key backend errors: show
        // fixed text instead of raw context/details.
        AccountControllerErrorStateReason::Storage { .. }
        | AccountControllerErrorStateReason::ApiFailure { .. }
        | AccountControllerErrorStateReason::Internal { .. } => "Something went wrong.".to_owned(),
    }
}

fn subscription_status_label(status: &NymVpnSubscriptionStatus) -> &'static str {
    match status {
        NymVpnSubscriptionStatus::Pending => "Pending",
        NymVpnSubscriptionStatus::Active => "Active",
    }
}

fn subscription_kind_label(kind: &NymVpnSubscriptionKind) -> String {
    match kind {
        NymVpnSubscriptionKind::OneMonth => "One month".to_owned(),
        NymVpnSubscriptionKind::OneYear => "One year".to_owned(),
        NymVpnSubscriptionKind::TwoYears => "Two years".to_owned(),
        NymVpnSubscriptionKind::Freepass => "Freepass".to_owned(),
        NymVpnSubscriptionKind::SixMonths => "Six months".to_owned(),
        NymVpnSubscriptionKind::Other(value) => value.clone(),
    }
}

fn account_desc(summary: Option<&VpnAccountSummary>) -> String {
    match summary.and_then(|summary| summary.subscription.as_ref()) {
        Some(subscription) => format!(
            "Plan {} — {}",
            subscription_status_label(&subscription.status),
            subscription_kind_label(&subscription.subscription.kind)
        ),
        None => "Account status is reported by the VPN service.".to_owned(),
    }
}

fn format_gb(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn traffic_text(summary: &VpnAccountSummary) -> String {
    if summary.fair_usage_data_unavailable {
        return "Usage data is currently unavailable.".to_owned();
    }
    let used = format_gb(summary.traffic_used_gb);
    if summary.traffic_limit_gb > 0 {
        format!(
            "{used} GB used of {} GB",
            format_gb(summary.traffic_limit_gb)
        )
    } else {
        format!("{used} GB used")
    }
}

fn daemon_text(daemon: Option<&DaemonState>) -> String {
    match daemon {
        Some(DaemonState::Ok(info)) => format!("v{} — {}", info.version, info.network),
        _ => "not connected".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use nym_vpn_lib_types::{NymVpnSubscription, Subscription, VpnAccountStatus};

    use super::*;
    use crate::bridge::DaemonInfo;

    fn summary(
        used: u64,
        limit: u64,
        fair_unavailable: bool,
        subscription: Option<Subscription>,
    ) -> VpnAccountSummary {
        VpnAccountSummary {
            traffic_used_gb: used,
            traffic_limit_gb: limit,
            traffic_reset_time: None,
            fair_usage_data_unavailable: fair_unavailable,
            account_addr: "account-addr".to_owned(),
            canonical_account_addr: None,
            auth_methods: Vec::new(),
            account_mode: None,
            subscription,
            is_subscription_stacked: false,
            account_status: VpnAccountStatus::Active,
            remaining_devices: 1,
            is_device_active: true,
            stale: false,
            last_synced_utc: time::OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn active_subscription(kind: NymVpnSubscriptionKind) -> Subscription {
        Subscription {
            status: NymVpnSubscriptionStatus::Active,
            subscription: NymVpnSubscription {
                created_on_utc: String::new(),
                last_updated_utc: String::new(),
                id: "sub".to_owned(),
                valid_until_utc: 0,
                valid_from_utc: 0,
                status: "active".to_owned(),
                kind,
                is_recurring: false,
            },
        }
    }

    #[test]
    fn account_state_labels_match_legacy_tones() {
        assert_eq!(
            account_state_info(None),
            ("Unknown".to_owned(), BadgeTone::Warn)
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::ReadyToConnect)),
            ("Active".to_owned(), BadgeTone::Residential)
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::Syncing)),
            ("Syncing…".to_owned(), BadgeTone::Warn)
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::PendingSubscription)),
            ("Activating plan…".to_owned(), BadgeTone::Warn)
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::LoggedOut)),
            ("Logged out".to_owned(), BadgeTone::Danger)
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::Error(
                AccountControllerErrorStateReason::BandwidthExceeded {
                    context: "traffic".to_owned(),
                }
            ))),
            (
                "This account has used all of its bandwidth.".to_owned(),
                BadgeTone::Danger
            )
        );
        assert_eq!(
            account_state_info(Some(&AccountControllerState::Error(
                AccountControllerErrorStateReason::InactiveSubscription
            ))),
            (
                "This account has no active plan.".to_owned(),
                BadgeTone::Danger
            )
        );
    }

    #[test]
    fn internal_account_errors_use_fixed_text_without_daemon_details() {
        for reason in [
            AccountControllerErrorStateReason::Storage {
                context: "dummy storage context".to_owned(),
                details: "dummy storage details".to_owned(),
            },
            AccountControllerErrorStateReason::ApiFailure {
                context: "dummy api context".to_owned(),
                details: "dummy api details".to_owned(),
            },
            AccountControllerErrorStateReason::Internal {
                context: "dummy internal context".to_owned(),
                details: "dummy internal details".to_owned(),
            },
        ] {
            let text = account_error_text(&reason);
            assert_eq!(text, "Something went wrong.");
            assert!(!text.contains("dummy"));
        }
    }

    #[test]
    fn subscription_description_formats_status_and_kind() {
        assert_eq!(
            account_desc(None),
            "Account status is reported by the VPN service."
        );
        let no_sub = summary(0, 0, false, None);
        assert_eq!(
            account_desc(Some(&no_sub)),
            "Account status is reported by the VPN service."
        );
        let with_sub = summary(
            1,
            10,
            false,
            Some(active_subscription(NymVpnSubscriptionKind::OneMonth)),
        );
        assert_eq!(account_desc(Some(&with_sub)), "Plan Active — One month");
        let other = summary(
            1,
            10,
            false,
            Some(active_subscription(NymVpnSubscriptionKind::Other(
                "Custom".to_owned(),
            ))),
        );
        assert_eq!(account_desc(Some(&other)), "Plan Active — Custom");
    }

    #[test]
    fn traffic_text_matches_legacy_formatting() {
        let unavailable = summary(0, 10, true, None);
        assert_eq!(
            traffic_text(&unavailable),
            "Usage data is currently unavailable."
        );
        let used_only = summary(1234, 0, false, None);
        assert_eq!(traffic_text(&used_only), "1,234 GB used");
        let used_of_limit = summary(12, 1_000_000, false, None);
        assert_eq!(traffic_text(&used_of_limit), "12 GB used of 1,000,000 GB");
        assert_eq!(format_gb(0), "0");
        assert_eq!(format_gb(999), "999");
        assert_eq!(format_gb(1_000), "1,000");
        assert_eq!(format_gb(999_999), "999,999");
    }

    #[test]
    fn exit_class_note_only_when_exit_overrides_filter() {
        assert_eq!(
            exit_class_note(&ExitPoint::Auto {
                exclude_entry_point_country: false,
                exclude_user_country: false,
            }),
            None
        );
        assert_eq!(
            exit_class_note(&ExitPoint::Country {
                two_letter_iso_country_code: "DE".to_owned(),
            }),
            None
        );
        assert_eq!(
            exit_class_note(&ExitPoint::Region {
                region: "Europe".to_owned(),
            }),
            None
        );
        assert_eq!(
            exit_class_note(&ExitPoint::Random),
            Some("Currently overridden by a pinned or random exit.")
        );
    }

    #[test]
    fn segmented_mappings_round_trip() {
        for (index, pref) in [
            (0, ExitClass::Any),
            (1, ExitClass::Residential),
            (2, ExitClass::Datacenter),
        ] {
            assert_eq!(exit_class_index(pref), index);
            assert_eq!(exit_class_from_index(index), pref);
        }
        for (index, mode) in [
            (0, BridgeMode::Off),
            (1, BridgeMode::Auto),
            (2, BridgeMode::On),
        ] {
            assert_eq!(bridge_mode_index(mode), index);
            assert_eq!(bridge_mode_from_index(index), mode);
        }
    }

    #[test]
    fn daemon_text_shows_version_and_network_only_when_ok() {
        let info = DaemonInfo {
            version: "2026.18.1".to_owned(),
            network: "mainnet".to_owned(),
            git_commit: "test".to_owned(),
        };
        assert_eq!(
            daemon_text(Some(&DaemonState::Ok(info))),
            "v2026.18.1 — mainnet"
        );
        assert_eq!(
            daemon_text(Some(&DaemonState::Down("offline".to_owned()))),
            "not connected"
        );
        assert_eq!(daemon_text(None), "not connected");
    }
}
