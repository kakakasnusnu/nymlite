//! Connect screen, ported from `nym-vpn-app/src/screens/Connect.tsx`.
//!
//! Layout follows the legacy CSS:
//! - a static map stage (`connect-stage`) framing the entry/exit markers with
//!   `view_for_points`, a dashed route arc and clickable entry/exit pins
//!   (pan/zoom/fit interaction belongs only to the Locations map);
//! - a centred glass card (`connect-card`, 740 px max) docked over the bottom
//!   of the stage with live status, progress/error, entry/exit route cards,
//!   the Connect/Disconnect action and the WireGuard/Mixnet segmented mode
//!   switch.
//!
//! Repaint policy: while the tunnel is connected and this screen is visible,
//! the session timer ticks once per wall-clock second (the live route arc
//! advances on the same tick). The busy spinner and pulsing status states tick
//! at ~20 fps only while active. Otherwise no steady repaint happens on this
//! screen; disconnected idle draws no frames beyond daemon/bridge events.

use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Id, Painter, Pos2, Rect, Sense, Shadow,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use nym_vpn_lib_types::{
    EntryPoint, ErrorStateReason, EstablishConnectionState, Gateway, TunnelState,
};

use crate::app::{NymLiteApp, RouteKey};
use crate::bridge::ExitClass;
use crate::flags::FlagAtlas;
use crate::icons::{Icon, paint_icon};
use crate::map::{self, MapView, view_for_points};
use crate::nodes::{
    self, Hop, NodeClass, NodeKind, NodeView, PowerAction, RouteDisplay, RouteMarker, TunnelKind,
    VpnMode,
};
use crate::status;
use crate::theme;
use crate::widgets::{
    self,
    badges::{self, BadgeTone, DotTone},
    buttons, segmented, tooltips,
};

const CARD_BORDER: f32 = 1.0;
const CARD_PAD_X: f32 = 18.0;
const CARD_PAD_TOP: f32 = 16.0;
const CARD_PAD_BOTTOM: f32 = 14.0;
const CSS_LINE_HEIGHT: f32 = 1.45;
const HEAD_H: f32 = 24.0;
const SUB_GAP: f32 = 2.0;
const SUB_H: f32 = 18.0;
const STAGE_BAR_GAP: f32 = 6.0;
const STAGE_BAR_H: f32 = 4.0;
const STAGE_SEG_W: f32 = 16.0;
const STAGE_SEG_GAP: f32 = 4.0;
const ROUTE_MARGIN: f32 = 12.0;
const ROUTE_SIDE_BORDER: f32 = 1.0;
const ROUTE_PAD_X: f32 = 14.0;
const ROUTE_PAD_TOP: f32 = 11.0;
const ROUTE_PAD_BOTTOM: f32 = 12.0;
const ROUTE_GAP: f32 = 3.0;
const ROUTE_KICKER_FONT: f32 = 11.0;
const ROUTE_KICKER_H: f32 = ROUTE_KICKER_FONT * CSS_LINE_HEIGHT;
const ROUTE_MAIN_H: f32 = theme::FONT_ROUTE_MAIN * CSS_LINE_HEIGHT;
const ROUTE_META_H: f32 = 21.0;
const CTA_MARGIN: f32 = 12.0;
const CTA_H: f32 = 46.0;
const MODE_MARGIN: f32 = 12.0;
const MODE_RULE_AND_PAD: f32 = 12.0; // 1px border + 11px padding-top
const ERROR_MARGIN: f32 = 10.0;
const ERROR_STRONG: &str = "Could not establish the tunnel.";

const ROUTE_DASH_ON: f32 = 2.0;
const ROUTE_DASH_PERIOD: f32 = 8.0;
const ROUTE_STROKE_W: f32 = 2.0;

const MARKER_HIT_SIZE: f32 = 30.0;
const MARKER_PIN_RADIUS: f32 = 7.0;
const MARKER_BORDER_W: f32 = 2.5;
const MARKER_RING: f32 = 5.0;
const MARKER_GLOW_BLUR: u8 = 20;
const MARKER_GHOST_RING: f32 = 3.0;
const MARKER_HOVER_SCALE: f32 = 1.18;

const MAP_HINT_PAD_X: f32 = 12.0;
const MAP_HINT_PAD_Y: f32 = 4.0;
const MAP_HINT_BORDER: f32 = 1.0;
const MAP_HINT_FONT: f32 = 12.0;
const MAP_HINT_H: f32 =
    MAP_HINT_FONT * CSS_LINE_HEIGHT + MAP_HINT_PAD_Y * 2.0 + MAP_HINT_BORDER * 2.0;
const MAP_HINT: &str =
    "Pick an entry and exit location — or connect and the map will show the route chosen for you.";
const MODE_OPTIONS: [&str; 2] = ["WireGuard", "Mixnet"];

/// CSS auto height of `.route-side` (border-box).
fn route_card_height() -> f32 {
    ROUTE_SIDE_BORDER * 2.0
        + ROUTE_PAD_TOP
        + ROUTE_KICKER_H
        + ROUTE_GAP
        + ROUTE_MAIN_H
        + ROUTE_GAP
        + ROUTE_META_H
        + ROUTE_PAD_BOTTOM
}

/// Owned snapshot of everything the Connect card needs, taken before the UI
/// closures borrow `app` mutably for map interaction and commands.
struct Snapshot {
    mode: VpnMode,
    kind: TunnelKind,
    progress: Option<EstablishConnectionState>,
    connecting: Option<nodes::ConnectingInfo>,
    connecting_elapsed_ms: i64,
    connecting_stage_elapsed_ms: i64,
    connected_at_ms: Option<i64>,
    exit_endpoint: Option<String>,
    entry: RouteDisplay,
    exit: RouteDisplay,
    entry_pinned: bool,
    exit_pinned: bool,
    entry_class: Option<NodeClass>,
    exit_class: Option<NodeClass>,
    exit_class_only: Option<ExitClass>,
    entry_marker: Option<RouteMarker>,
    exit_marker: Option<RouteMarker>,
    error: Option<String>,
    /// Daemon error reason behind `error` (when it came from tunnel state),
    /// so performance failures can offer contextual recovery actions.
    error_reason: Option<ErrorStateReason>,
    /// Advisory pre-flight hint: the current selection has no gateway above
    /// the Low score band, so Connect would likely fail with a performance
    /// error. Only set while disconnected/errored and no error is showing.
    preflight_hint: Option<String>,
}

/// True when every gateway the current selection could pick scores Low (or
/// has no score yet). Advisory only: the client's bands need not match the
/// daemon's "performant" threshold exactly, so this never blocks Connect.
fn selection_all_slow(
    view: &NodeView<'_>,
    gateways: &[Gateway],
    mixnet: bool,
    class: Option<ExitClass>,
) -> bool {
    if view.kind == NodeKind::Address {
        return false;
    }
    let mut any_candidate = false;
    for gw in gateways {
        let in_selection = match view.kind {
            NodeKind::Gateway => view
                .gateway
                .is_some_and(|pinned| pinned.identity_key == gw.identity_key),
            NodeKind::Country => view.country_code.as_deref().is_some_and(|code| {
                nodes::gateway_country_code(gw).is_some_and(|cc| cc.eq_ignore_ascii_case(code))
            }),
            NodeKind::Region => gw
                .location
                .as_ref()
                .is_some_and(|loc| loc.region == view.title),
            NodeKind::Auto | NodeKind::Random | NodeKind::Address => true,
        };
        if !in_selection {
            continue;
        }
        if let Some(cls) = class.filter(|c| !c.is_any()) {
            let want = match cls {
                ExitClass::Residential => NodeClass::Residential,
                ExitClass::Datacenter => NodeClass::Datacenter,
                ExitClass::Any => NodeClass::Unknown,
            };
            if nodes::gateway_class(gw) != want {
                continue;
            }
        }
        any_candidate = true;
        if nodes::score_rank(nodes::gateway_score(gw, mixnet)) > 1 {
            return false;
        }
    }
    if any_candidate {
        return true;
    }
    // Zero matching candidates: warn for scoped selections (country/region/
    // pinned gateway, or a class filter that matches nothing). An unfiltered
    // Automatic/Random with no candidates just means the list is still
    // loading — suppress that case.
    matches!(
        view.kind,
        NodeKind::Country | NodeKind::Region | NodeKind::Gateway
    ) || class.is_some_and(|c| !c.is_any())
}

/// Restriction-aware copy for performance errors, e.g. "No exit gateway in
/// Russia with Residential only is fast enough right now."
fn performance_detail(
    hop_word: &str,
    view: &NodeView<'_>,
    class_only: Option<ExitClass>,
) -> String {
    let place = match view.kind {
        NodeKind::Country | NodeKind::Region => format!(" in {}", view.title),
        NodeKind::Gateway => " selected".to_owned(),
        _ => String::new(),
    };
    let class_part = class_only
        .filter(|c| !c.is_any())
        .map(|c| format!(" with {} only", c.label()))
        .unwrap_or_default();
    format!("No {hop_word} gateway{place}{class_part} is fast enough right now.")
}

/// One-click recovery for a performance error banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryAction {
    /// Clear the exit-class restriction to Any, then connect.
    ConnectWithAny,
    OpenLocations(Hop),
    RetryConnect,
}

/// Recovery buttons for the error banner: (label, action, is_primary).
/// Empty unless the failure is a performance error. Never auto-applied —
/// every action happens only when the user clicks its button.
fn recovery_actions(
    reason: Option<&ErrorStateReason>,
    exit_class_only: Option<ExitClass>,
) -> Vec<(&'static str, RecoveryAction, bool)> {
    match reason {
        Some(ErrorStateReason::PerformantExitGatewayUnavailable) => {
            if exit_class_only.is_some_and(|c| !c.is_any()) {
                vec![
                    (
                        "Connect with Any exit class",
                        RecoveryAction::ConnectWithAny,
                        true,
                    ),
                    (
                        "Pick another exit",
                        RecoveryAction::OpenLocations(Hop::Exit),
                        false,
                    ),
                ]
            } else {
                vec![
                    (
                        "Pick another exit",
                        RecoveryAction::OpenLocations(Hop::Exit),
                        true,
                    ),
                    ("Try again", RecoveryAction::RetryConnect, false),
                ]
            }
        }
        Some(ErrorStateReason::PerformantEntryGatewayUnavailable) => vec![
            (
                "Pick another entry",
                RecoveryAction::OpenLocations(Hop::Entry),
                true,
            ),
            ("Try again", RecoveryAction::RetryConnect, false),
        ],
        _ => Vec::new(),
    }
}

const RECOVERY_BTN_H: f32 = 30.0;
const RECOVERY_GAP: f32 = 8.0;
const RECOVERY_TOP_MARGIN: f32 = 10.0;
const PREFLIGHT_MARGIN: f32 = 10.0;
const PREFLIGHT_H: f32 = 18.0;

/// Route-card badges for one hop, derived from the gateway actually
/// named in the card's detail line (live gateway when connected,
/// otherwise the configured pinned gateway):
/// - class badge: that gateway's class (Residential/Datacenter);
/// - pinned badge: only when that gateway is pinned as a favorite in
///   the Locations screen. A configured gateway alone is NOT "pinned".
fn route_badges(
    display_gateway: Option<&Gateway>,
    favorites: &std::collections::HashSet<String>,
    hop: Hop,
) -> (bool, Option<NodeClass>) {
    match display_gateway {
        Some(gw) => {
            let pinned = favorites.contains(&crate::screens::locations::favorite_key(
                hop,
                &gw.identity_key,
            ));
            (pinned, Some(nodes::gateway_class(gw)))
        }
        None => (false, None),
    }
}

fn take_snapshot(app: &NymLiteApp) -> Option<Snapshot> {
    let config = app.config.as_ref()?;
    let mode = VpnMode::from_config(config);
    let kind = nodes::tunnel_kind(app.tunnel.as_ref());
    let live = nodes::live_gateways(app.tunnel.as_ref());

    let entry_gateways = app.gateways_for(mode.gateway_type(Hop::Entry));
    let exit_gateways = app.gateways_for(mode.gateway_type(Hop::Exit));
    let recent = app.recent_for(mode.tunnel_type());

    let entry_actual: Option<&Gateway> = live
        .entry
        .and_then(|info| nodes::find_gateway(entry_gateways, &info.id));
    let exit_actual: Option<&Gateway> = live
        .exit
        .and_then(|info| nodes::find_gateway(exit_gateways, &info.id));

    let entry_view = nodes::resolve_entry(&config.entry_point, entry_gateways);
    let exit_view = nodes::resolve_exit(&config.exit_point, exit_gateways);

    let entry = nodes::describe_route(Some(&entry_view), entry_actual);
    let exit = nodes::describe_route(Some(&exit_view), exit_actual);

    // Badges key off the gateway named in the detail line: the live
    // gateway when connected/connecting, else the configured pinned
    // gateway (`describe_route` prefers actual the same way). "Pinned"
    // additionally requires that gateway to be a Locations favorite.
    let entry_display_gateway = entry_actual.or(entry_view.gateway);
    let exit_display_gateway = exit_actual.or(exit_view.gateway);
    let (entry_pinned, entry_class) = route_badges(
        entry_display_gateway,
        &app.locations_ui.favorite_gateways,
        Hop::Entry,
    );
    let (exit_pinned, exit_class) = route_badges(
        exit_display_gateway,
        &app.locations_ui.favorite_gateways,
        Hop::Exit,
    );
    let exit_class_only = if exit_view.kind != NodeKind::Gateway
        && !app.exit_class_pref.is_any()
        && matches!(
            exit_view.kind,
            NodeKind::Auto | NodeKind::Country | NodeKind::Region
        ) {
        Some(app.exit_class_pref)
    } else {
        None
    };

    let entry_marker = nodes::resolve_marker(
        Hop::Entry,
        &entry_view,
        entry_gateways,
        live.entry,
        recent.and_then(|r| r.entry.first()),
    );
    let exit_marker = nodes::resolve_marker(
        Hop::Exit,
        &exit_view,
        exit_gateways,
        live.exit,
        recent.and_then(|r| r.exit.first()),
    );

    let progress = match app.tunnel.as_ref() {
        Some(TunnelState::Connecting { state, .. }) => Some(*state),
        _ => None,
    };
    let connecting = nodes::connecting_info(app.tunnel.as_ref());
    let now_ms = NymLiteApp::now_ms();
    let connecting_elapsed_ms = app
        .connecting_since_ms
        .map(|since| (now_ms - since).max(0))
        .unwrap_or(0);
    let connecting_stage_elapsed_ms = app
        .connecting_stage_since_ms
        .map(|since| (now_ms - since).max(0))
        .unwrap_or(0);
    let (error_reason, error) = match app.tunnel.as_ref() {
        Some(TunnelState::Error(reason)) => {
            let text = match reason {
                ErrorStateReason::PerformantExitGatewayUnavailable => {
                    performance_detail("exit", &exit_view, exit_class_only)
                }
                ErrorStateReason::PerformantEntryGatewayUnavailable => {
                    performance_detail("entry", &entry_view, None)
                }
                _ => status::describe_tunnel_error(reason),
            };
            (Some(reason.clone()), Some(text))
        }
        _ => (None, app.tunnel_error.clone()),
    };

    // Pre-flight (advisory): while disconnected, warn before the attempt
    // when the selection has no gateway above the Low band. Exit wins over
    // entry when both are slow; suppressed while an error banner shows.
    let preflight_hint =
        if error.is_none() && matches!(kind, TunnelKind::Disconnected | TunnelKind::Error) {
            let mixnet = mode == VpnMode::Mixnet;
            if selection_all_slow(&exit_view, exit_gateways, mixnet, exit_class_only) {
                Some(format!(
                    "All matching exits look slow right now — Connect may fail. {}",
                    match exit_class_only {
                        Some(cls) if !cls.is_any() => {
                            format!("Try Any class or another country.")
                        }
                        _ => "Try another country.".to_owned(),
                    }
                ))
            } else if selection_all_slow(&entry_view, entry_gateways, mixnet, None) {
                Some(
                    "All matching entries look slow right now — Connect may fail. \
                 Try another country."
                        .to_owned(),
                )
            } else {
                None
            }
        } else {
            None
        };

    Some(Snapshot {
        mode,
        kind,
        progress,
        connecting,
        connecting_elapsed_ms,
        connecting_stage_elapsed_ms,
        connected_at_ms: live.connected_at_ms,
        exit_endpoint: live.exit_endpoint,
        entry,
        exit,
        entry_pinned,
        exit_pinned,
        entry_class,
        exit_class,
        exit_class_only,
        entry_marker,
        exit_marker,
        error,
        error_reason,
        preflight_hint,
    })
}

/// Small painted button used for error-banner recovery actions.
fn paint_recovery_button(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    label: &str,
    primary: bool,
    enabled: bool,
) -> bool {
    if rect.width() <= 1.0 || rect.height() <= 1.0 {
        return false;
    }
    let resp = ui.interact(
        rect,
        Id::new(("connect-recovery", label)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let (fill, stroke, fg) = if primary {
        let fill = if hovered {
            theme::ACCENT
        } else {
            theme::ACCENT.gamma_multiply(0.85)
        };
        let fill = if enabled {
            fill
        } else {
            fill.gamma_multiply(0.5)
        };
        (fill, Stroke::NONE, theme::BG)
    } else {
        let fill = if hovered {
            crate::widgets::mix(theme::SURFACE, theme::ACCENT, 0.08)
        } else {
            Color32::TRANSPARENT
        };
        (fill, Stroke::new(1.0_f32, theme::LINE_STRONG), theme::TEXT)
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font_semibold(12.5),
        fg,
    );
    enabled && resp.clicked()
}

/// Daemon-not-reachable setup card (Connect tab fallback when there is no
/// config snapshot). Offers the verified official-daemon download/install
/// flow when the `nym-vpnd` service is not installed at all.
pub fn daemon_setup_card(app: &mut NymLiteApp, ui: &mut egui::Ui) {
    use crate::app::DaemonInstallState;

    app.poll_daemon_install();
    let service_present = app.daemon_service_present_cached();
    let missing = service_present == Some(false);
    let state = app.daemon_install_state.clone();

    ui.vertical_centered(|ui| {
        ui.add_space(120.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(560.0, 400.0), egui::Sense::hover());
        let painter = ui.painter().clone();
        painter.rect_filled(rect, egui::CornerRadius::same(22), theme::SURFACE);
        painter.rect(
            rect,
            egui::CornerRadius::same(22),
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(1.0_f32, theme::LINE),
            egui::StrokeKind::Inside,
        );
        let mut inner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink(32.0))
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        inner.set_width(rect.width() - 64.0);
        paint_icon(
            inner.painter(),
            egui::pos2(rect.center().x, rect.top() + 58.0),
            40.0,
            Icon::Shield,
            theme::WARN,
            1.6,
        );
        inner.add_space(38.0);
        inner.label(
            egui::RichText::new(if missing {
                "Nym daemon not found"
            } else {
                "VPN service not reachable"
            })
            .size(20.0)
            .strong()
            .color(theme::TEXT),
        );
        inner.add_space(8.0);
        inner.add(
            egui::Label::new(
                egui::RichText::new(
                    "NymLite connects to the official Nym daemon (nym-vpnd), which provides \
                     the tunnel and account. It is not running or not installed on this machine.",
                )
                .size(13.5)
                .color(theme::TEXT_DIM),
            )
            .wrap(),
        );
        inner.add_space(14.0);
        match &state {
            DaemonInstallState::Busy(msg) => {
                inner.label(
                    egui::RichText::new(msg.as_str())
                        .size(13.5)
                        .color(theme::TEXT_2),
                );
                inner.add_space(10.0);
                inner.spinner();
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
            }
            DaemonInstallState::Ready(ready) => {
                // Show just the CN (e.g. "NYM Technologies SA") — the raw
                // subject is a long OID list with non-ASCII place names.
                let publisher = ready
                    .signer
                    .split("CN=")
                    .nth(1)
                    .map(|rest| rest.split(',').next().unwrap_or(rest).trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("NYM Technologies SA");
                inner.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "Verified installer ready: {} ({:.0} MB)\nPublisher: {}\nSHA-256: {}…",
                            ready.name,
                            ready.size as f32 / 1_000_000.0,
                            publisher,
                            &ready.sha256[..32.min(ready.sha256.len())]
                        ))
                        .size(12.5)
                        .color(theme::TEXT_DIM),
                    )
                    .wrap(),
                );
                inner.add_space(12.0);
                let install_label = if ready.daemon_only_possible {
                    "Install daemon only"
                } else {
                    "Install daemon"
                };
                if buttons::button(&mut inner, install_label, buttons::ButtonStyle::Primary)
                    .clicked()
                {
                    app.request_daemon_install_run();
                }
                inner.add_space(6.0);
                inner.label(
                    egui::RichText::new(if ready.daemon_only_possible {
                        "Installs only the daemon service from the verified installer — no Nym GUI app. Windows will ask for administrator permission (UAC)."
                    } else {
                        "Windows will ask for administrator permission (UAC) — the prompt comes from Nymtech's official installer."
                    })
                    .size(12.0)
                    .color(theme::TEXT_DIM),
                );
            }
            DaemonInstallState::Installed => {
                inner.label(
                    egui::RichText::new("Daemon installed — connecting to the service…")
                        .size(13.5)
                        .color(theme::TEXT_2),
                );
            }
            DaemonInstallState::Idle | DaemonInstallState::Failed(_) => {
                if let DaemonInstallState::Failed(msg) = &state {
                    inner.add(
                        egui::Label::new(
                            egui::RichText::new(msg.as_str()).size(12.5).color(theme::WARN_TEXT),
                        )
                        .wrap(),
                    );
                    inner.add_space(10.0);
                }
                if missing {
                    let bundled = crate::shell::daemon_install::bundled_setup_available();
                    if buttons::button(
                        &mut inner,
                        if bundled {
                            "Install daemon"
                        } else {
                            "Download daemon installer"
                        },
                        buttons::ButtonStyle::Primary,
                    )
                    .clicked()
                    {
                        app.request_daemon_download();
                    }
                    inner.add_space(8.0);
                    inner.add(
                        egui::Label::new(
                            egui::RichText::new(if bundled {
                                "Installs the bundled, signature-verified Nym daemon only — no download and no Nym GUI app. Nothing installs without your confirmation."
                            } else {
                                "Downloads the latest official Nym installer, verifies its NYM Technologies signature and release checksum, and installs only after your confirmation."
                            })
                            .size(12.0)
                            .color(theme::TEXT_DIM),
                        )
                        .wrap(),
                    );
                }
                inner.add_space(8.0);
                if buttons::link_button(&mut inner, "Open the official download page").clicked() {
                    let _ = crate::shell::external::open_external("https://nym.com/download/windows");
                }
            }
        }
    });
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, now: f64) {
    app.track_connecting();
    let Some(snap) = take_snapshot(app) else {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG))
            .show(ctx, |ui| {
                daemon_setup_card(app, ui);
            });
        return;
    };

    // Route key: when entry/exit markers change, frame them exactly like the
    // legacy Connect map. The view is computed synchronously with no pan/zoom
    // and no animation; the Connect map is a static, auto-framed stage.
    let route_key: RouteKey = (
        snap.entry_marker.as_ref().map(|m| (m.lat, m.lon, m.ghost)),
        snap.exit_marker.as_ref().map(|m| (m.lat, m.lon, m.ghost)),
    );
    // Wrap-aware: place the exit point on the dateline copy nearest the
    // entry point so Pacific routes frame across the seam instead of
    // spanning the whole world.
    let marker_points: Vec<Pos2> = {
        let entry_pt = snap
            .entry_marker
            .as_ref()
            .map(|m| map::project(m.lat as f32, m.lon as f32));
        let mut pts: Vec<Pos2> = entry_pt.into_iter().collect();
        if let Some(exit) = snap.exit_marker.as_ref() {
            let exit_pt = map::project(exit.lat as f32, exit.lon as f32);
            let exit_pt = match pts.first() {
                Some(&e) => map::wrap_point_near(exit_pt, e.x),
                None => exit_pt,
            };
            pts.push(exit_pt);
        }
        pts
    };
    let target_view = view_for_points(&marker_points);
    app.connect_route_key = Some(route_key);
    app.connect_view = Some(target_view);
    let view = target_view;
    // The legacy Connect map has no country hover/selection; clear any state
    // left over from the Locations map so no tooltip or highlight leaks in.
    app.hovered = None;
    app.selected = None;

    let mut picked_hop: Option<Hop> = None;
    let mut picked_mode: Option<VpnMode> = None;
    let mut power_click: Option<PowerAction> = None;
    let mut recovery_click: Option<RecoveryAction> = None;

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            let painter = ui.painter().clone();
            painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);

            // Subtle legacy page glow behind the map
            // (styles.css `.main` radial-gradient: 900px 420px at 50% -10%,
            // rgba(20, 231, 111, 0.055), fades to transparent at 70%).
            paint_page_glow(&painter, rect);

            // ── card geometry (needed before the map stage) ────────────────
            let seg_options: [&str; 2] = MODE_OPTIONS;
            let seg_size = segmented::segmented_size(&painter, &seg_options);
            let card_w = ((rect.width() - 48.0).max(0.0)).min(theme::CONNECT_CARD_WIDTH);
            let content_w = (card_w - CARD_BORDER * 2.0 - CARD_PAD_X * 2.0).max(0.0);
            let error_h = snap
                .error
                .as_deref()
                .map(|text| badges::error_banner_height(&painter, content_w, ERROR_STRONG, text))
                .unwrap_or(0.0);
            let recovery_actions =
                recovery_actions(snap.error_reason.as_ref(), snap.exit_class_only);
            let recovery_h = if recovery_actions.is_empty() {
                0.0
            } else {
                RECOVERY_TOP_MARGIN + RECOVERY_BTN_H
            };
            let preflight_shown = snap.preflight_hint.is_some() && snap.error.is_none();
            let route_card_h = route_card_height();
            // Segmented establish-progress bar sits under the sub-line only
            // while connecting; reserve its height dynamically so other
            // states keep the legacy card height.
            let stage_bar_index = match (snap.kind, snap.connecting) {
                (TunnelKind::Connecting, Some(info)) => Some(nodes::paced_progress_stage_index(
                    info.state,
                    snap.connecting_elapsed_ms,
                )),
                _ => None,
            };
            let mut content_h = HEAD_H + SUB_GAP + SUB_H;
            if stage_bar_index.is_some() {
                content_h += STAGE_BAR_GAP + STAGE_BAR_H;
            }
            if snap.error.is_some() {
                content_h += ERROR_MARGIN + error_h + recovery_h;
            }
            content_h += ROUTE_MARGIN + route_card_h;
            if preflight_shown {
                content_h += PREFLIGHT_MARGIN + PREFLIGHT_H;
            }
            content_h += CTA_MARGIN + CTA_H;
            content_h += MODE_MARGIN + MODE_RULE_AND_PAD + seg_size.y;
            // CSS border-box: the 1px card border is inside card_w/card_h.
            let card_h = CARD_BORDER * 2.0 + CARD_PAD_TOP + content_h + CARD_PAD_BOTTOM;
            let card_bottom = rect.bottom() - 20.0;
            let card_top = card_bottom - card_h;
            let card_rect = Rect::from_min_size(
                pos2(rect.center().x - card_w * 0.5, card_top),
                vec2(card_w, card_h),
            );

            // ── map stage ──────────────────────────────────────────────────
            // Legacy `.connect-stage` fills the space above the dock and clips
            // an oversized `.connect-map` frame: width min(100% - 32px, 1060),
            // aspect ratio from the map, centered vertically in the stage.
            // It is NOT shrunk to fit the stage height.
            let (stage_rect, map_rect) =
                connect_stage_and_map(rect, card_top, ctx.screen_rect().height());
            let map_ok =
                map_rect.width() > 1.0 && map_rect.height() > 1.0 && stage_rect.height() > 0.0;

            // Baseline marker positions for hit-testing and painting, with
            // the marker-aware vertical anchor applied.
            let mut view = view;
            let base_map_rect = map_rect;
            let (mut map_rect, mut entry_pos, mut exit_pos) = project_and_anchor(
                map_rect,
                stage_rect,
                view,
                snap.entry_marker.as_ref(),
                snap.exit_marker.as_ref(),
            );
            // Guaranteed fit: if either anchored marker sits outside the
            // visible stage box (e.g. a tall route inflated the view to
            // full-world so the wrapped dateline copy falls off-edge),
            // reframe on the wrapped midpoint and re-project once.
            if let (Some(e), Some(x)) = (entry_pos, exit_pos) {
                let box_left = stage_rect.left() + 24.0;
                let box_right = stage_rect.right() - 24.0;
                let box_top = stage_rect.top() + 28.0;
                let box_bottom = stage_rect.bottom() - STAGE_FADE_H - 24.0;
                let outside = |p: Pos2| {
                    p.x < box_left || p.x > box_right || p.y < box_top || p.y > box_bottom
                };
                if outside(e) || outside(x) {
                    if let (Some(em), Some(xm)) =
                        (snap.entry_marker.as_ref(), snap.exit_marker.as_ref())
                    {
                        let entry_pt = map::project(em.lat as f32, em.lon as f32);
                        let exit_pt = map::wrap_point_near(
                            map::project(xm.lat as f32, xm.lon as f32),
                            entry_pt.x,
                        );
                        view = ensure_route_fits(view, stage_rect, entry_pt, exit_pt);
                        let (mr, ep, xp) = project_and_anchor(
                            base_map_rect,
                            stage_rect,
                            view,
                            snap.entry_marker.as_ref(),
                            snap.exit_marker.as_ref(),
                        );
                        map_rect = mr;
                        entry_pos = ep;
                        exit_pos = xp;
                    }
                }
            }
            let stage_painter = painter.with_clip_rect(stage_rect);

            // Draw the world, route arc and markers. The Connect map is the
            // legacy static WorldMap: no country hover/selection and no map
            // gestures; only the marker buttons are interactive.
            if map_ok {
                app.paint_world(&stage_painter, map_rect, view, None, None, true);
                // No route arc while disconnected: hollow markers + the dock's
                // "Disconnected" state carry the meaning (a split arc read
                // as a rendering bug). Connected/connecting keep the arc.
                if matches!(snap.kind, TunnelKind::Connected | TunnelKind::Connecting)
                    && let (Some(from), Some(to)) = (entry_pos, exit_pos)
                {
                    paint_route_arc(&stage_painter, from, to, map_rect, false);
                }
                paint_stage_bottom_fade(&stage_painter, stage_rect);
                paint_stage_side_fades(&stage_painter, stage_rect);
                let hollow = !matches!(snap.kind, TunnelKind::Connected | TunnelKind::Connecting);
                if let (Some(marker), Some(pos)) = (snap.entry_marker.as_ref(), entry_pos) {
                    if paint_marker(
                        ui,
                        &stage_painter,
                        stage_rect,
                        pos,
                        Hop::Entry,
                        marker.ghost,
                        hollow,
                    ) {
                        picked_hop = Some(Hop::Entry);
                    }
                }
                if let (Some(marker), Some(pos)) = (snap.exit_marker.as_ref(), exit_pos) {
                    if paint_marker(
                        ui,
                        &stage_painter,
                        stage_rect,
                        pos,
                        Hop::Exit,
                        marker.ghost,
                        hollow,
                    ) {
                        picked_hop = Some(Hop::Exit);
                    }
                }
            }

            // Map hint pill when neither marker is available.
            if entry_pos.is_none() && exit_pos.is_none() {
                paint_map_hint(&painter, rect, stage_rect.bottom());
            }

            // ── dock card ──────────────────────────────────────────────────
            painter.add(
                Shadow {
                    offset: [0, 22],
                    blur: 60,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 128),
                }
                .as_shape(card_rect, CornerRadius::same(theme::RADIUS_CARD)),
            );
            painter.rect(
                card_rect,
                CornerRadius::same(theme::RADIUS_CARD),
                theme::CARD_GLASS,
                Stroke::new(1.0_f32, theme::LINE_STRONG),
                StrokeKind::Inside,
            );

            // CSS border-box: position content inside the 1px border + padding.
            let content_left = card_rect.left() + CARD_BORDER + CARD_PAD_X;
            let content_right = card_rect.right() - CARD_BORDER - CARD_PAD_X;

            // State head: dot + label (+ live timer).
            let mut y = card_rect.top() + CARD_BORDER + CARD_PAD_TOP;
            let head_center_y = y + HEAD_H * 0.5;
            let now_ms = NymLiteApp::now_ms();
            let state_font = theme::font_semibold(theme::FONT_CONNECT_STATE);
            let label = nodes::power_label(snap.kind);
            let label_w = widgets::text_width(&painter, label, state_font.clone());
            let timer = if snap.kind == TunnelKind::Connected {
                let at = snap.connected_at_ms.unwrap_or(now_ms);
                let text = nodes::format_duration(now_ms - at);
                let width = widgets::text_width(&painter, &text, theme::mono(theme::FONT_SM));
                Some((text, width))
            } else {
                None
            };
            let timer_w = timer
                .as_ref()
                .map(|(_, w)| 4.0 + 13.0 + 5.0 + *w)
                .unwrap_or(0.0);
            let head_gap = 9.0;
            let group_w = 8.0
                + head_gap
                + label_w
                + timer.as_ref().map(|_| head_gap + timer_w).unwrap_or(0.0);
            let group_left = card_rect.center().x - group_w * 0.5;

            let (dot_tone, dot_pulse) = match nodes::power_dot(snap.kind) {
                nodes::PowerDot::Neutral => (DotTone::Neutral, false),
                nodes::PowerDot::Ok => (DotTone::Ok, false),
                nodes::PowerDot::WarnPulse => (DotTone::Warn, true),
                nodes::PowerDot::Err => (DotTone::Err, false),
                nodes::PowerDot::Warn => (DotTone::Warn, false),
            };
            badges::paint_dot(
                &painter,
                pos2(group_left + 4.0, head_center_y),
                dot_tone,
                dot_pulse,
                now,
            );
            let label_x = group_left + 8.0 + head_gap;
            painter.text(
                pos2(label_x, head_center_y),
                Align2::LEFT_CENTER,
                label,
                state_font,
                theme::TEXT,
            );
            if let Some((timer_text, timer_text_w)) = timer {
                let timer_left = label_x + label_w + head_gap + 4.0;
                let color = theme::TEXT_DIM;
                let clock_center = pos2(timer_left + 13.0 * 0.5, head_center_y);
                paint_icon(
                    &painter,
                    clock_center,
                    13.0,
                    Icon::Clock,
                    color,
                    1.8 * 13.0 / 24.0,
                );
                painter.text(
                    pos2(timer_left + 13.0 + 5.0, head_center_y),
                    Align2::LEFT_CENTER,
                    timer_text,
                    theme::mono(theme::FONT_SM),
                    color,
                );
                let _ = timer_text_w;
            }
            y += HEAD_H;

            // Sub status line.
            y += SUB_GAP;
            let sub = match (snap.kind, snap.connecting) {
                (TunnelKind::Connecting, Some(info)) => {
                    // Text and bar show the same paced stage so every one of
                    // the seven stage texts actually appears (~0.8s each);
                    // try/fallback still come from the actual daemon state.
                    let shown_state = stage_bar_index
                        .map(nodes::progress_state_for_index)
                        .unwrap_or(info.state);
                    nodes::connecting_sub(
                        nodes::ConnectingInfo {
                            state: shown_state,
                            ..info
                        },
                        snap.connecting_stage_elapsed_ms,
                    )
                }
                _ => nodes::power_sub(
                    snap.kind,
                    snap.mode,
                    snap.progress,
                    snap.exit_endpoint.as_deref(),
                ),
            };
            let sub_color = if snap.kind == TunnelKind::Connected {
                theme::ACCENT_STRONG
            } else {
                theme::TEXT_DIM
            };
            let sub_shown = widgets::truncate_text(&painter, &sub, theme::font(12.5), content_w);
            painter.text(
                pos2(card_rect.center().x, y + SUB_H * 0.5),
                Align2::CENTER_CENTER,
                sub_shown,
                theme::font(12.5),
                sub_color,
            );
            y += SUB_H;

            // Segmented establish-progress bar (v7 style): small segments,
            // no labels. Bar and sub-line text share the paced stage index,
            // dwelling ~0.8s per stage and never leading the actual stage,
            // so reaching the last segment shortly precedes Connected.
            if let Some(current) = stage_bar_index {
                y += STAGE_BAR_GAP;
                let count = nodes::PROGRESS_STAGE_COUNT as f32;
                let bar_w = count * STAGE_SEG_W + (count - 1.0) * STAGE_SEG_GAP;
                let mut seg_x = card_rect.center().x - bar_w * 0.5;
                // The current segment pulses so a long final stage still
                // reads as active work rather than a stuck bar.
                let pulse = (0.65 + 0.35 * (now * 2.5).sin()) as f32;
                let current_color = theme::ACCENT_STRONG.gamma_multiply(pulse);
                for index in 0..nodes::PROGRESS_STAGE_COUNT {
                    let color = if index < current {
                        theme::ACCENT
                    } else if index == current {
                        current_color
                    } else {
                        theme::LINE_STRONG
                    };
                    painter.rect(
                        Rect::from_min_size(pos2(seg_x, y), vec2(STAGE_SEG_W, STAGE_BAR_H)),
                        CornerRadius::same(2),
                        color,
                        Stroke::NONE,
                        StrokeKind::Inside,
                    );
                    seg_x += STAGE_SEG_W + STAGE_SEG_GAP;
                }
                y += STAGE_BAR_H;
            }

            // Error banner (+ recovery actions for performance failures).
            if let Some(error) = snap.error.as_deref() {
                y += ERROR_MARGIN;
                let banner = Rect::from_min_size(pos2(content_left, y), vec2(content_w, error_h));
                badges::paint_error_banner(&painter, banner, ERROR_STRONG, error);
                y += error_h;
                if !recovery_actions.is_empty() {
                    y += RECOVERY_TOP_MARGIN;
                    let btn_font = theme::font_semibold(12.5);
                    let mut btn_x = content_left;
                    for (label, action, primary) in &recovery_actions {
                        let btn_w = widgets::text_width(&painter, label, btn_font.clone()) + 26.0;
                        let btn_rect = Rect::from_min_size(
                            pos2(btn_x, y),
                            vec2(btn_w.min(content_right - btn_x).max(0.0), RECOVERY_BTN_H),
                        );
                        if paint_recovery_button(
                            ui,
                            &painter,
                            btn_rect,
                            label,
                            *primary,
                            !app.busy_connect,
                        ) {
                            recovery_click = Some(*action);
                        }
                        btn_x += btn_w + RECOVERY_GAP;
                    }
                    y += RECOVERY_BTN_H;
                }
            }

            // Route switch: entry card | chevron | exit card.
            y += ROUTE_MARGIN;
            let gap = 8.0;
            let join_w = 30.0;
            let side_w = ((content_w - join_w - gap * 2.0) * 0.5).max(0.0);
            let entry_rect = Rect::from_min_size(pos2(content_left, y), vec2(side_w, route_card_h));
            let join_rect = Rect::from_min_size(
                pos2(entry_rect.right() + gap, y),
                vec2(join_w, route_card_h),
            );
            let exit_rect =
                Rect::from_min_size(pos2(join_rect.right() + gap, y), vec2(side_w, route_card_h));

            let flags = app.flags.as_ref();
            let entry_meta = RouteMeta {
                pinned: snap.entry_pinned,
                class_badge: snap.entry_class,
                class_only: None,
            };
            let exit_meta = RouteMeta {
                pinned: snap.exit_pinned,
                class_badge: snap.exit_class,
                // Whole-country/region/auto selections show no gateway-class
                // badge on the card (the class filter still applies and is
                // used by pre-flight/recovery copy via the snapshot field).
                class_only: None,
            };
            if paint_route_side(
                ui,
                &painter,
                entry_rect,
                Hop::Entry,
                &snap.entry,
                entry_meta,
                flags,
            ) {
                picked_hop = Some(Hop::Entry);
            }
            // Join chevron.
            paint_icon(
                &painter,
                join_rect.center(),
                17.0,
                Icon::ChevronRight,
                theme::TEXT_DIM,
                1.8 * 17.0 / 24.0,
            );
            if paint_route_side(
                ui,
                &painter,
                exit_rect,
                Hop::Exit,
                &snap.exit,
                exit_meta,
                flags,
            ) {
                picked_hop = Some(Hop::Exit);
            }
            y += route_card_h;

            // Advisory pre-flight hint (all matching gateways look slow).
            if preflight_shown {
                y += PREFLIGHT_MARGIN;
                let hint = snap.preflight_hint.as_deref().unwrap_or_default();
                let hint_shown =
                    widgets::truncate_text(&painter, hint, theme::font(12.5), content_w);
                painter.text(
                    pos2(card_rect.center().x, y + PREFLIGHT_H * 0.5),
                    Align2::CENTER_CENTER,
                    hint_shown,
                    theme::font(12.5),
                    theme::WARN_TEXT,
                );
                y += PREFLIGHT_H;
            }

            // Connect / Disconnect action.
            y += CTA_MARGIN;
            let cta_rect = Rect::from_min_size(pos2(content_left, y), vec2(content_w, CTA_H));
            let stop = nodes::is_stop(snap.kind);
            let busy = app.busy_connect;
            let action_label = nodes::action_label(snap.kind, busy);
            let enabled = nodes::action_enabled(snap.kind, busy);
            let response =
                buttons::connect_action_at(ui, cta_rect, action_label, stop, !enabled, busy, now);
            if response.clicked() {
                power_click = Some(nodes::power_action(snap.kind, busy));
            }
            y += CTA_H;

            // Mode segmented control.
            y += MODE_MARGIN;
            painter.line_segment(
                [pos2(content_left, y), pos2(content_right, y)],
                Stroke::new(1.0_f32, theme::LINE),
            );
            y += MODE_RULE_AND_PAD;
            let selected_mode = match snap.mode {
                VpnMode::Wg => 0,
                VpnMode::Mixnet => 1,
            };
            let seg_rect =
                Rect::from_min_size(pos2(card_rect.center().x - seg_size.x * 0.5, y), seg_size);
            if let Some(index) = segmented::segmented_at(
                ui,
                "connect-mode",
                seg_rect,
                &seg_options,
                selected_mode,
                false,
            ) {
                picked_mode = Some(if index == 1 {
                    VpnMode::Mixnet
                } else {
                    VpnMode::Wg
                });
            }
            let _ = y;
        });

    // Apply UI actions after painting.
    if let Some(action) = power_click {
        match action {
            PowerAction::Connect => app.connect(),
            PowerAction::Disconnect => app.disconnect(),
            PowerAction::None => {}
        }
    }
    if let Some(mode) = picked_mode {
        app.set_mode(mode);
    }
    if let Some(hop) = picked_hop {
        app.open_locations(hop);
    }
    // Performance-error recovery: only ever on an explicit button click.
    // ConnectWithAny queues SetExitClass ahead of Connect on the same
    // bridge channel, so the daemon applies the relaxed class first.
    match recovery_click {
        Some(RecoveryAction::ConnectWithAny) => {
            if app.locations_ui.pending_class.is_none() {
                app.select_exit_class(ExitClass::Any);
            }
            app.connect();
        }
        Some(RecoveryAction::OpenLocations(hop)) => app.open_locations(hop),
        Some(RecoveryAction::RetryConnect) => app.connect(),
        None => {}
    }

    // Keepalive repaint policy: the route arc is static (the legacy dash
    // flow animation was abandoned — it forced a ~30fps full repaint,
    // ~10% of one core, for a purely decorative effect), so while connected
    // only the session timer needs a tick, once a second. Disconnected idle
    // stays event-driven; the busy spinner ticks at ~20 fps only while a
    // connect/disconnect command is in flight.
    if snap.kind == TunnelKind::Connected {
        ctx.request_repaint_after(Duration::from_millis(1_000));
    }
    // While connecting, tick so the elapsed timer, stage changes and the
    // pulsing dot keep moving (a frozen line reads as "stuck").
    if snap.kind == TunnelKind::Connecting {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    if app.busy_connect {
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

/// Soft radial page glow matching legacy
/// `radial-gradient(900px 420px at 50% -10%, rgba(20,231,111,.055), transparent 70%)`:
/// an ellipse reaching transparent at 70% of its 900x420 radii.
fn paint_page_glow(painter: &Painter, rect: Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let center = pos2(rect.center().x, rect.top() - rect.height() * 0.10);
    let rx = 900.0_f32;
    let ry = 420.0_f32;
    let fade_end = 0.70_f32;
    let base = Color32::from_rgba_unmultiplied(20, 231, 111, 14);
    let segments = 48usize;
    let rings = 12usize;
    let vertex = |angle: f32, t: f32| -> egui::epaint::Vertex {
        let alpha = if t >= fade_end {
            0.0
        } else {
            base.a() as f32 * (1.0 - t / fade_end)
        };
        egui::epaint::Vertex {
            pos: center + vec2(angle.cos() * rx * t, angle.sin() * ry * t),
            uv: egui::epaint::WHITE_UV,
            color: Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha as u8),
        }
    };
    let mut mesh = egui::Mesh::default();
    mesh.vertices.push(vertex(0.0, 0.0));
    for ring in 1..=rings {
        let t = ring as f32 / rings as f32;
        for seg in 0..segments {
            let angle = seg as f32 / segments as f32 * std::f32::consts::TAU;
            mesh.vertices.push(vertex(angle, t));
        }
    }
    for seg in 0..segments {
        let next = (seg + 1) % segments;
        let first = 1 + seg as u32;
        let first_next = 1 + next as u32;
        mesh.add_triangle(0, first, first_next);
        for ring in 1..rings {
            let a = 1 + (ring - 1) as u32 * segments as u32 + seg as u32;
            let a_next = 1 + (ring - 1) as u32 * segments as u32 + next as u32;
            let b = 1 + ring as u32 * segments as u32 + seg as u32;
            let b_next = 1 + ring as u32 * segments as u32 + next as u32;
            mesh.add_triangle(a, b, b_next);
            mesh.add_triangle(a, b_next, a_next);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Legacy Connect geometry: `.connect-stage` is the clip region above the
/// dock; the map fills the stage width (minus 16px margins each side) with
/// the map aspect ratio, centered vertically in the stage and clipped (not
/// shrunk) when it is taller than the stage. The legacy 1060px cap is dropped
/// so large windows use the full stage instead of leaving dead space at both
/// sides.
///
/// Cover-fit refinement: when the stage is taller than the width-driven map,
/// the map is scaled up to the stage height instead (clipped horizontally),
/// so no empty band shows above/below the world. When the map overflows
/// vertically, only 40% of the overflow is cropped from the top (60% from
/// the bottom) so the empty southern ocean does not sit as a dead band
/// above the dock card, while route markers near the bottom of the framed
/// view stay clear of the dock. Same triangle count — the stage clip is
/// GPU-side, so this costs nothing measurable.
fn connect_stage_and_map(rect: Rect, card_top: f32, _viewport_h: f32) -> (Rect, Rect) {
    let stage_bottom = (card_top + 10.0).max(rect.top());
    let stage_rect = Rect::from_min_max(
        pos2(rect.left(), rect.top()),
        pos2(rect.right(), stage_bottom),
    );
    let stage_content_h = (stage_bottom - rect.top() - 4.0).max(0.0);
    let mut map_w = (rect.width() - 32.0).max(0.0);
    let mut map_h = map_w / map::map_aspect();
    if map_h < stage_content_h {
        map_h = stage_content_h;
        map_w = map_h * map::map_aspect();
    }
    let content_top = rect.top() + 4.0;
    let overflow_y = (map_h - stage_content_h).max(0.0);
    let map_top = content_top - overflow_y * 0.40;
    let cx = rect.center().x;
    let map_rect = Rect::from_min_max(
        pos2(cx - map_w * 0.5, map_top),
        pos2(cx + map_w * 0.5, map_top + map_h),
    );
    (stage_rect, map_rect)
}

/// Projects the entry/exit markers into `map_rect` using the legacy
/// `toViewPercent` math and nudges overlapping markers apart by 1.8%.
fn markers_screen_points(
    map_rect: Rect,
    view: MapView,
    entry: Option<&RouteMarker>,
    exit: Option<&RouteMarker>,
) -> (Option<Pos2>, Option<Pos2>) {
    if map_rect.width() <= 0.0
        || map_rect.height() <= 0.0
        || view.width <= 0.0
        || view.height <= 0.0
    {
        return (None, None);
    }
    let to_pct = |p: Pos2| -> (f32, f32) {
        (
            (p.x - view.x) / view.width * 100.0,
            (p.y - view.y) / view.height * 100.0,
        )
    };
    // Wrap-aware: entry on the dateline copy nearest the view center
    // (the view may itself cross the seam, e.g. x=670 width=740), exit on
    // the copy nearest that entry copy. Without this the unwrapped entry
    // projects far off-screen whenever the framing view wraps.
    let view_cx = view.x + view.width * 0.5;
    let entry_pt =
        entry.map(|m| map::wrap_point_near(map::project(m.lat as f32, m.lon as f32), view_cx));
    let exit_pt = exit.map(|m| {
        let p = map::project(m.lat as f32, m.lon as f32);
        match entry_pt {
            Some(e) => map::wrap_point_near(p, e.x),
            None => map::wrap_point_near(p, view_cx),
        }
    });
    let mut entry_pct = entry_pt.map(to_pct);
    let mut exit_pct = exit_pt.map(to_pct);
    if let (Some(a), Some(b)) = (entry_pct, exit_pct)
        && (a.0 - b.0).abs() < 2.0
        && (a.1 - b.1).abs() < 2.0
    {
        entry_pct = Some(((a.0 - 1.8).max(1.0), a.1));
        exit_pct = Some(((b.0 + 1.8).min(99.0), b.1));
    }
    let to_screen = |(px, py): (f32, f32)| {
        pos2(
            map_rect.left() + px / 100.0 * map_rect.width(),
            map_rect.top() + py / 100.0 * map_rect.height(),
        )
    };
    (entry_pct.map(to_screen), exit_pct.map(to_screen))
}

/// Samples the legacy `M x1 y1 Q cx cy x2 y2` route arc in screen space and
/// returns the points plus cumulative arc lengths.
fn sample_route_curve(from: Pos2, to: Pos2, map_rect: Rect) -> (Vec<Pos2>, Vec<f32>, f32) {
    let w = map_rect.width();
    let h = map_rect.height();
    if w <= 0.0 || h <= 0.0 {
        return (Vec::new(), Vec::new(), 0.0);
    }
    let x1 = (from.x - map_rect.left()) / w * 100.0;
    let y1 = (from.y - map_rect.top()) / h * 100.0;
    let x2 = (to.x - map_rect.left()) / w * 100.0;
    let y2 = (to.y - map_rect.top()) / h * 100.0;
    let cx = (x1 + x2) * 0.5;
    let lift = ((x2 - x1).abs() * 0.22 + (y2 - y1).abs() * 0.2).clamp(5.0, 20.0);
    let cy = (y1.min(y2) - lift).max(2.0);
    let ctrl = pos2(
        map_rect.left() + cx / 100.0 * w,
        map_rect.top() + cy / 100.0 * h,
    );

    let approx_len = from.distance(to) * 1.2 + 8.0;
    let steps = ((approx_len / 1.0) as usize).clamp(48, 400);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let a = mt * mt;
        let b = 2.0 * mt * t;
        let c = t * t;
        pts.push(pos2(
            a * from.x + b * ctrl.x + c * to.x,
            a * from.y + b * ctrl.y + c * to.y,
        ));
    }

    let mut lengths = Vec::with_capacity(pts.len());
    lengths.push(0.0);
    let mut total = 0.0f32;
    for pair in pts.windows(2) {
        total += pair[0].distance(pair[1]);
        lengths.push(total);
    }
    (pts, lengths, total)
}

fn point_at_distance(pts: &[Pos2], lengths: &[f32], d: f32) -> Pos2 {
    if pts.is_empty() {
        return Pos2::ZERO;
    }
    if pts.len() == 1 {
        return pts[0];
    }
    let d = d.clamp(0.0, *lengths.last().unwrap_or(&0.0));
    let idx = lengths
        .partition_point(|&l| l < d)
        .saturating_sub(1)
        .min(pts.len() - 2);
    let seg_len = lengths[idx + 1] - lengths[idx];
    let f = if seg_len > 0.0 {
        (d - lengths[idx]) / seg_len
    } else {
        0.0
    };
    pts[idx] + (pts[idx + 1] - pts[idx]) * f
}

/// Clips the sampled curve to the arc-length interval `[a, b]`, interpolating
/// exact endpoints so each dash is a complete round-capped stroke.
fn route_polyline_between(pts: &[Pos2], lengths: &[f32], a: f32, b: f32) -> Vec<Pos2> {
    let mut points = vec![point_at_distance(pts, lengths, a)];
    for (i, &len) in lengths
        .iter()
        .enumerate()
        .skip(1)
        .take(lengths.len().saturating_sub(2))
    {
        if len > a + 0.01 && len < b - 0.01 {
            points.push(pts[i]);
        }
    }
    points.push(point_at_distance(pts, lengths, b));
    points
}

/// Dash intervals (arc-length) for a route of the given total length.
/// Connected/connecting (`split == false`): the full curve. Disconnected
/// (`split == true`): two stubs at the ends with a clear middle gap, so
/// the map does not imply a live route. The legacy `route-flow` animation
/// was abandoned: egui redraws the whole UI per frame, so flowing dashes
/// cost a permanent ~30fps repaint (~10% of one core) while connected.
fn route_dash_intervals(total: f32, split: bool) -> Vec<(f32, f32)> {
    const SPLIT_KEEP: f32 = 0.36;
    let ranges: &[(f32, f32)] = if split {
        &[
            (0.0, total * SPLIT_KEEP),
            (total * (1.0 - SPLIT_KEEP), total),
        ]
    } else {
        &[(0.0, total)]
    };
    let mut intervals = Vec::new();
    for &(lo, hi) in ranges {
        let first_k = (lo / ROUTE_DASH_PERIOD).floor() as i32;
        let last_k = (hi / ROUTE_DASH_PERIOD).ceil() as i32;
        for k in first_k..=last_k {
            let a = (k as f32 * ROUTE_DASH_PERIOD).max(lo);
            let b = (k as f32 * ROUTE_DASH_PERIOD + ROUTE_DASH_ON).min(hi);
            if b - a > 0.01 {
                intervals.push((a, b));
            }
        }
    }
    intervals
}

/// Builds the legacy dashed route arc (`stroke-dasharray: 2 6`,
/// `stroke-linecap: round`, `opacity: .9`) from marker centre to marker
/// centre, exactly like the SVG path. Markers are painted on top afterwards,
/// just as `.map-marker` (z-index 3) covers `.map-route` (z-index 1).
fn route_dash_polylines(from: Pos2, to: Pos2, map_rect: Rect, split: bool) -> Vec<Vec<Pos2>> {
    let (pts, lengths, total) = sample_route_curve(from, to, map_rect);
    if total <= 0.0 {
        return Vec::new();
    }
    route_dash_intervals(total, split)
        .into_iter()
        .map(|(a, b)| route_polyline_between(&pts, &lengths, a, b))
        .collect()
}

/// Dashed, gradient route arc. Colours follow the legacy `userSpaceOnUse`
/// linear gradient along the straight entry->exit vector (`#14e76f` ->
/// `#a78bfa`). `split` (disconnected) draws dimmed end stubs with a middle
/// gap instead of a continuous route.
fn paint_route_arc(painter: &Painter, from: Pos2, to: Pos2, map_rect: Rect, split: bool) {
    for dash in route_dash_polylines(from, to, map_rect, split) {
        let Some(&first) = dash.first() else {
            continue;
        };
        let last = *dash.last().unwrap_or(&first);
        let mid = first + (last - first) * 0.5;
        let mut color = route_gradient_color(from, to, mid);
        if split {
            color = Color32::from_rgba_unmultiplied(
                color.r(),
                color.g(),
                color.b(),
                (f32::from(color.a()) * 0.4) as u8,
            );
        }
        painter.add(egui::Shape::line(dash, Stroke::new(ROUTE_STROKE_W, color)));
        // SVG `stroke-linecap: round`: 1px end caps for the 2px stroke.
        let cap = ROUTE_STROKE_W * 0.5;
        painter.circle_filled(first, cap, color);
        painter.circle_filled(last, cap, color);
    }
}

fn route_gradient_color(from: Pos2, to: Pos2, p: Pos2) -> Color32 {
    let dir = to - from;
    let len2 = dir.length_sq();
    let t = if len2 > 1e-6 {
        ((p - from).dot(dir) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    gradient_color(t)
}

fn gradient_color(t: f32) -> Color32 {
    let a = theme::ACCENT;
    let b = theme::VIOLET;
    let lerp = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        230,
    )
}

/// Soft CSS `box-shadow: 0 0 <blur>px <color>` approximation around a circle
/// as a radial-gradient disc: full color out to `diameter`, fading to
/// transparent at `diameter/2 + blur`. (egui's blurred-rect `Shadow` shape
/// renders spiky corner artifacts on tiny rects — the visible tick marks
/// around the 6px route-card dots — so it is not used here.)
fn paint_circle_glow(painter: &Painter, center: Pos2, diameter: f32, blur: u8, color: Color32) {
    if diameter <= 0.0 || color.a() == 0 {
        return;
    }
    const SEGMENTS: usize = 28;
    let r_in = diameter * 0.5;
    let r_out = r_in + blur as f32;
    let vertex = |pos: Pos2, c: Color32| egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color: c,
    };
    let clear = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.push(vertex(center, color));
    for seg in 0..SEGMENTS {
        let angle = seg as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let dir = vec2(angle.cos(), angle.sin());
        mesh.vertices.push(vertex(center + dir * r_in, color));
        mesh.vertices.push(vertex(center + dir * r_out, clear));
    }
    for seg in 0..SEGMENTS {
        let next = (seg + 1) % SEGMENTS;
        let a = 1 + seg as u32 * 2;
        let b = a + 1;
        let a_next = 1 + next as u32 * 2;
        let b_next = a_next + 1;
        mesh.add_triangle(0, a, a_next);
        mesh.add_triangle(a, b, b_next);
        mesh.add_triangle(a, b_next, a_next);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Height of the Connect stage bottom fade (points). Kept short and low:
/// it softens the crop edge above the dock, it must not dim a band of map.
const STAGE_FADE_H: f32 = 80.0;

/// Width of the Connect stage left/right edge fades (points). Symmetric
/// treatment of both horizontal crop edges so a landmass cut on one side
/// and open ocean on the other reads as deliberate framing, not uneven
/// cropping.
const STAGE_SIDE_FADE_W: f32 = 70.0;

/// Fades the bottom of the Connect map stage into the window background so
/// the cropped map edge (and the ocean areas flanking the dock card) blend
/// out instead of ending in a hard line. Eased three-stop gradient (barely
/// there at the top, full at the dock). Painted after world+arc but before
/// markers, so pins stay crisp.
fn paint_stage_bottom_fade(painter: &Painter, stage_rect: Rect) {
    let fade_top = stage_rect.bottom() - STAGE_FADE_H;
    if fade_top >= stage_rect.bottom() || stage_rect.width() <= 0.0 {
        return;
    }
    let bg = theme::BG;
    let vertex = |pos: Pos2, a: u8| egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color: Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), a),
    };
    // (y offset from fade_top, alpha) stops: eased in, full at the bottom.
    let stops = [
        (0.0_f32, 0_u8),
        (STAGE_FADE_H * 0.55, 70),
        (STAGE_FADE_H, 255),
    ];
    let mut mesh = egui::Mesh::default();
    for &(dy, a) in &stops {
        mesh.vertices
            .push(vertex(pos2(stage_rect.left(), fade_top + dy), a));
        mesh.vertices
            .push(vertex(pos2(stage_rect.right(), fade_top + dy), a));
    }
    mesh.add_triangle(0, 2, 3);
    mesh.add_triangle(0, 3, 1);
    mesh.add_triangle(2, 4, 5);
    mesh.add_triangle(2, 5, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Fades both horizontal edges of the Connect map stage into the window
/// background, mirroring `paint_stage_bottom_fade` rotated 90°. The cover-fit
/// map crops land on one side while the other side is ocean; identical eased
/// fades on both edges make the crop read as intentional framing. Painted
/// after world+arc but before markers, so pins stay crisp.
fn paint_stage_side_fades(painter: &Painter, stage_rect: Rect) {
    let w = STAGE_SIDE_FADE_W.min(stage_rect.width() * 0.25);
    if w <= 0.0 || stage_rect.height() <= 0.0 {
        return;
    }
    let bg = theme::BG;
    let vertex = |pos: Pos2, a: u8| egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color: Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), a),
    };
    // (distance from the stage edge, alpha) stops: full at the edge, eased
    // out to nothing at the inner boundary.
    let stops = [(0.0_f32, 255_u8), (w * 0.45, 70), (w, 0)];
    for left_side in [true, false] {
        let mut mesh = egui::Mesh::default();
        for &(d, a) in &stops {
            let x = if left_side {
                stage_rect.left() + d
            } else {
                stage_rect.right() - d
            };
            mesh.vertices.push(vertex(pos2(x, stage_rect.top()), a));
            mesh.vertices.push(vertex(pos2(x, stage_rect.bottom()), a));
        }
        mesh.add_triangle(0, 2, 3);
        mesh.add_triangle(0, 3, 1);
        mesh.add_triangle(2, 4, 5);
        mesh.add_triangle(2, 5, 3);
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Vertical shift for the cover-fit map rect so the route markers land
/// centered in the *visible* stage area (above the dock), instead of the
/// fixed 40% top-crop anchor fighting the route framing. Clamped so the
/// map still covers the stage bottom, pulled up so the lowest marker stays
/// above the bottom fade, and pushed down (past top coverage) when needed
/// to keep the highest marker on-screen.
fn marker_anchor_offset(map_rect: Rect, stage_rect: Rect, marker_ys: &[f32]) -> f32 {
    let Some((&top_y, &bottom_y)) = marker_ys
        .iter()
        .min_by(|a, b| a.total_cmp(b))
        .zip(marker_ys.iter().max_by(|a, b| a.total_cmp(b)))
    else {
        return 0.0;
    };
    let content_top = stage_rect.top() + 4.0;
    let stage_bottom = stage_rect.bottom();
    let content_h = (stage_bottom - content_top).max(0.0);
    let desired_mid = content_top + content_h * 0.45;
    let dy_desired = desired_mid - (top_y + bottom_y) * 0.5;
    // Coverage: map must keep covering [content_top, stage_bottom].
    let dy_min = stage_bottom - map_rect.bottom();
    let dy_max = content_top - map_rect.top();
    let (lo, hi) = if dy_min <= dy_max {
        (dy_min, dy_max)
    } else {
        (dy_max, dy_min)
    };
    let mut dy = dy_desired.clamp(lo, hi);
    // Highest marker inside the top edge. This may exceed the coverage
    // clamp `hi`: the gap it opens is above the map's top edge (arctic
    // ocean, painted in the window background color), while a marker
    // pushed off-screen is a functional loss. Bottom coverage (`lo`)
    // stays hard — a gap there would sit right above the dock.
    let top_dy = content_top + MARKER_PIN_RADIUS + 9.0 - top_y;
    dy = dy.max(top_dy);
    // Lowest marker (plus pin radius + margin) above the fade start.
    // Applied last so the dock-side marker wins when a very tall span
    // cannot fit both.
    let marker_ceiling = stage_bottom - STAGE_FADE_H - MARKER_PIN_RADIUS - 9.0;
    dy = dy.min(marker_ceiling - bottom_y).max(lo);
    // Hard stage clip beats the soft fade: if the top marker is still
    // above the stage top (tall spans at full-world zoom cannot fit the
    // fade-adjusted box), pull it back inside the stage and let the
    // bottom marker intrude into the fade instead of losing the top pin
    // entirely off-stage.
    let top_pin_dy = content_top + MARKER_PIN_RADIUS + 9.0 - top_y;
    if top_y + dy < content_top + MARKER_PIN_RADIUS + 9.0 {
        let bottom_limit_dy = stage_bottom - MARKER_PIN_RADIUS - 2.0 - bottom_y;
        dy = if bottom_limit_dy >= top_pin_dy {
            top_pin_dy
        } else {
            (top_pin_dy + bottom_limit_dy) * 0.5
        };
        dy = dy.max(lo);
    }
    dy
}

/// Projects markers into `map_rect` and shifts the rect vertically by the
/// marker-anchor offset. Returns the (possibly shifted) rect and points.
fn project_and_anchor(
    map_rect: Rect,
    stage_rect: Rect,
    view: MapView,
    entry: Option<&RouteMarker>,
    exit: Option<&RouteMarker>,
) -> (Rect, Option<Pos2>, Option<Pos2>) {
    let (entry_pos, exit_pos) = markers_screen_points(map_rect, view, entry, exit);
    let marker_ys: Vec<f32> = [entry_pos, exit_pos]
        .iter()
        .flatten()
        .map(|p| p.y)
        .collect();
    let dy = marker_anchor_offset(map_rect, stage_rect, &marker_ys);
    if dy.abs() > 0.01 {
        let shifted = map_rect.translate(vec2(0.0, dy));
        let (e2, x2) = markers_screen_points(shifted, view, entry, exit);
        (shifted, e2, x2)
    } else {
        (map_rect, entry_pos, exit_pos)
    }
}

/// Reframe `view` on the wrapped marker midpoint at the smallest width
/// that keeps BOTH markers inside the visible stage box. The cover-fit
/// screen rect is stage-derived, so the visible fractions of the map
/// rect come from the stage alone: `map_h_px = max(stage_h,
/// stage_w/aspect)`, `map_w_px = map_h_px * aspect`. Required view width
/// follows from each axis's span / (visible fraction * margin). This may
/// zoom IN from a full-width view (tall routes whose dateline copy would
/// otherwise fall off-edge) or out from a tight one. Map-space points:
/// `exit_pt` is already the dateline copy nearest `entry_pt` (span_x
/// <= MAP_WIDTH/2 by construction, so a fitting width always exists on X).
fn ensure_route_fits(_view: MapView, stage_rect: Rect, entry_pt: Pos2, exit_pt: Pos2) -> MapView {
    let aspect = map::map_aspect();
    let stage_w = stage_rect.width().max(1.0);
    let stage_h = stage_rect.height().max(1.0);
    let map_h_px = (stage_w / aspect).max(stage_h);
    let map_w_px = map_h_px * aspect;
    let visible_top = stage_rect.top() + 28.0;
    let visible_bottom = stage_rect.bottom() - STAGE_FADE_H - 24.0;
    let fw = ((stage_w - 48.0) / map_w_px).clamp(0.05, 1.0);
    let fh = ((visible_bottom - visible_top) / map_h_px).clamp(0.05, 1.0);
    let span_x = (exit_pt.x - entry_pt.x).abs();
    let span_y = (exit_pt.y - entry_pt.y).abs();
    let req_w = span_x / (fw * 0.92);
    let req_h_w = (span_y / (fh * 0.92)) * aspect;
    // Cap just below full width: `MapView::clamp` forces x=0 at width >=
    // MAP_WIDTH, which would silently un-wrap a midpoint-centered view
    // (painters/markers would disagree). 999 keeps the wrapped window.
    let width = req_w
        .max(req_h_w)
        .clamp(map::MIN_VIEW_WIDTH, map::MAP_WIDTH - 1.0);
    let height = width / aspect;
    let cx = (entry_pt.x + exit_pt.x) * 0.5;
    let cy = (entry_pt.y + exit_pt.y) * 0.5;
    MapView {
        // Even at full width, center on the wrapped midpoint (not x=0):
        // painters draw the +MAP_WIDTH copy, and the nearest-copy pair
        // (span_x <= 500) stays inside a 1000-wide window centered here.
        x: map::wrap_x(cx - width * 0.5),
        y: (cy - height * 0.5).clamp(0.0, (map::map_height() - height).max(0.0)),
        width,
        height,
    }
}

/// Paints a clickable entry/exit pin matching legacy `.map-marker` /
/// `.marker-pin`: 14px circle with a 2.5px dark border, a 5px soft ring and
/// a 20px glow (`box-shadow`), ghost = 0.55 opacity + 3px white ring, hover
/// scale 1.18. Returns true when clicked.
fn paint_marker(
    ui: &Ui,
    painter: &Painter,
    stage_rect: Rect,
    center: Pos2,
    hop: Hop,
    ghost: bool,
    hollow: bool,
) -> bool {
    let hit = Rect::from_center_size(center, vec2(MARKER_HIT_SIZE, MARKER_HIT_SIZE))
        .intersect(stage_rect);
    if hit.width() <= 0.0 || hit.height() <= 0.0 {
        return false;
    }
    let response = ui.interact(
        hit,
        Id::new(("connect-marker", hop.lower())),
        Sense::click(),
    );
    let hovered = response.hovered();
    let scale = if hovered { MARKER_HOVER_SCALE } else { 1.0 };
    let opacity = if ghost { 0.55 } else { 1.0 };
    let (fill, border, (r, g, b)) = match hop {
        Hop::Entry => (theme::ACCENT, theme::PIN_BORDER, (20u8, 231u8, 111u8)),
        Hop::Exit => (theme::VIOLET, theme::PIN_EXIT_BORDER, (167, 139, 250)),
    };
    let fill = fill.gamma_multiply(opacity);
    let border = border.gamma_multiply(opacity);

    if ghost {
        // Ghost: `box-shadow: 0 0 0 3px rgba(255,255,255,.07)` under the
        // element's 0.55 opacity.
        painter.circle_filled(
            center,
            (MARKER_PIN_RADIUS + MARKER_GHOST_RING) * scale,
            Color32::from_rgba_unmultiplied(255, 255, 255, (255.0_f32 * 0.07 * 0.55).round() as u8),
        );
    } else if !hollow {
        // Glow: `0 0 20px rgba(color,.65)` behind the pin.
        paint_circle_glow(
            painter,
            center,
            MARKER_PIN_RADIUS * 2.0 * scale,
            MARKER_GLOW_BLUR,
            Color32::from_rgba_unmultiplied(r, g, b, 166),
        );
        // Ring: `0 0 0 5px rgba(color,.16)` (spread around the border-box).
        painter.circle_filled(
            center,
            (MARKER_PIN_RADIUS + MARKER_RING) * scale,
            Color32::from_rgba_unmultiplied(r, g, b, 41),
        );
    }

    let outer = MARKER_PIN_RADIUS * scale;
    let inner = outer - MARKER_BORDER_W * scale;
    painter.circle_filled(center, outer, border);
    // Hollow while disconnected: dark interior ringed by the hop colour,
    // no glow — the pin reads as inactive/off.
    let inner_fill = if hollow { theme::BG } else { fill };
    painter.circle_filled(center, inner, inner_fill);

    let mut response = response;
    if hovered {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
    }
    let title = format!(
        "Change {} gateway{}",
        hop.lower(),
        if ghost {
            " (last used gateway, automatic selection)"
        } else {
            ""
        }
    );
    response
        .on_hover_ui(|ui| {
            tooltips::tooltip_body(ui, None, &title);
        })
        .clicked()
}

fn paint_map_hint(painter: &Painter, rect: Rect, stage_bottom: f32) {
    let font = theme::font(MAP_HINT_FONT);
    let max_w = (rect.width() - 48.0).max(0.0);
    let chrome_w = MAP_HINT_PAD_X * 2.0 + MAP_HINT_BORDER * 2.0;
    let text = widgets::truncate_text(painter, MAP_HINT, font.clone(), (max_w - chrome_w).max(0.0));
    let text_w = widgets::text_width(painter, &text, font.clone());
    let width = (text_w + chrome_w).min(max_w);
    let height = MAP_HINT_H;
    let pill = Rect::from_min_size(
        pos2(rect.center().x - width * 0.5, stage_bottom - 4.0 - height),
        vec2(width, height),
    );
    painter.rect(
        pill,
        CornerRadius::same(theme::RADIUS_PILL),
        Color32::from_rgba_unmultiplied(11, 14, 18, 153),
        Stroke::new(MAP_HINT_BORDER, theme::LINE),
        StrokeKind::Inside,
    );
    painter.text(
        pill.center(),
        Align2::CENTER_CENTER,
        text,
        font,
        theme::TEXT_DIM,
    );
}

#[derive(Clone, Copy)]
struct RouteMeta {
    pinned: bool,
    class_badge: Option<NodeClass>,
    class_only: Option<ExitClass>,
}

/// Paints a route card (`route-side`) and returns true when clicked.
fn paint_route_side(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    hop: Hop,
    display: &RouteDisplay,
    meta: RouteMeta,
    flags: Option<&FlagAtlas>,
) -> bool {
    let response = ui.interact(
        rect,
        Id::new(("connect-route", hop.lower())),
        Sense::click(),
    );
    let hovered = response.hovered();
    let (fill, border) = if hovered {
        (theme::SURFACE_2, theme::LINE_STRONG)
    } else {
        (theme::SURFACE, theme::LINE)
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_SIDE),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let left = rect.left() + ROUTE_SIDE_BORDER + ROUTE_PAD_X;
    let right = rect.right() - ROUTE_SIDE_BORDER - ROUTE_PAD_X;
    let accent = match hop {
        Hop::Entry => theme::ACCENT,
        Hop::Exit => theme::VIOLET,
    };
    let accent_rgb = match hop {
        Hop::Entry => (20u8, 231u8, 111u8),
        Hop::Exit => (167u8, 139u8, 250u8),
    };

    // Row geometry follows the CSS line boxes (`line-height: 1.45`) inside
    // the 1px border + padding.
    let content_top = rect.top() + ROUTE_SIDE_BORDER + ROUTE_PAD_TOP;
    let kicker_y = content_top + ROUTE_KICKER_H * 0.5;
    let main_top = content_top + ROUTE_KICKER_H + ROUTE_GAP;
    let main_y = main_top + ROUTE_MAIN_H * 0.5;
    let meta_top = main_top + ROUTE_MAIN_H + ROUTE_GAP;
    let meta_y = meta_top + ROUTE_META_H * 0.5;

    // Kicker row: hop dot (6px + 8px glow) + uppercase label + "Change ›".
    // The dot sits ~2px above the text rect center: LEFT_CENTER centers
    // the font's line box (ascent+descent), whose center is below the
    // all-caps glyphs' optical center, so a dot on the anchor reads low
    // against "ENTRY"/"EXIT" (measured on screen).
    let dot_center = pos2(left + 3.0, kicker_y - 2.0);
    paint_circle_glow(
        painter,
        dot_center,
        6.0,
        8,
        Color32::from_rgba_unmultiplied(accent_rgb.0, accent_rgb.1, accent_rgb.2, 179),
    );
    painter.circle_filled(dot_center, 3.0, accent);
    let kicker = hop.label().to_uppercase();
    painter.text(
        pos2(left + 6.0 + 7.0, kicker_y),
        Align2::LEFT_CENTER,
        kicker,
        theme::font_semibold(ROUTE_KICKER_FONT),
        theme::TEXT_DIM,
    );
    let edit_color = if hovered {
        theme::TEXT
    } else {
        theme::TEXT_DIM
    };
    let chev_left = right - 12.0;
    painter.text(
        pos2(chev_left - 1.0, kicker_y),
        Align2::RIGHT_CENTER,
        "Change",
        theme::font_semibold(ROUTE_KICKER_FONT),
        edit_color,
    );
    paint_icon(
        painter,
        pos2(right - 6.0, kicker_y),
        12.0,
        Icon::ChevronRight,
        edit_color,
        1.8 * 12.0 / 24.0,
    );

    // Main row: flag/globe + truncated title.
    let icon_left = left;
    let (icon_w, text_left) = match display.code.as_deref() {
        Some(code) => {
            // Optical alignment: flag height tracks the title's cap height
            // (FONT_ROUTE_MAIN ~20px → ~15px caps) and stays centered on
            // the same row center as the text and kicker dot.
            const FLAG_W: f32 = 21.0;
            const FLAG_H: f32 = 15.0;
            let flag_rect =
                Rect::from_min_size(pos2(icon_left, main_y - FLAG_H * 0.5), vec2(FLAG_W, FLAG_H));
            let painted = flags.is_some_and(|f| f.paint(painter, flag_rect, code));
            if painted {
                painter.rect_stroke(
                    flag_rect,
                    CornerRadius::same(theme::RADIUS_FLAG),
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 31)),
                    StrokeKind::Inside,
                );
            } else {
                // Unknown code fallback: `.badge.unknown.route-flag` with `?`.
                let (bg, fg) = BadgeTone::Unknown.colors();
                painter.rect_filled(flag_rect, CornerRadius::same(theme::RADIUS_FLAG), bg);
                painter.text(
                    flag_rect.center(),
                    Align2::CENTER_CENTER,
                    "?",
                    theme::font(11.0),
                    fg,
                );
            }
            (FLAG_W, icon_left + FLAG_W + 9.0)
        }
        None => {
            paint_icon(
                painter,
                pos2(icon_left + 10.0, main_y),
                20.0,
                Icon::Globe,
                theme::TEXT_2,
                1.8 * 20.0 / 24.0,
            );
            (20.0, icon_left + 20.0 + 9.0)
        }
    };
    let _ = icon_w;
    let title_max = (right - text_left).max(0.0);
    let title = widgets::truncate_text(
        painter,
        &display.title,
        theme::font_semibold(theme::FONT_ROUTE_MAIN),
        title_max,
    );
    painter.text(
        pos2(text_left, main_y),
        Align2::LEFT_CENTER,
        title,
        theme::font_semibold(theme::FONT_ROUTE_MAIN),
        theme::TEXT,
    );

    // Meta row: detail + pinned / class badges.
    let mut badges_list: Vec<(&str, BadgeTone)> = Vec::new();
    if let Some(class) = meta.class_badge {
        badges_list.push(class_badge(class));
    }
    if meta.pinned {
        badges_list.push(("Pinned", BadgeTone::Neutral));
    }
    if let Some(class_only) = meta.class_only {
        match class_only {
            ExitClass::Residential => {
                badges_list.push(("Residential only", BadgeTone::Residential));
            }
            ExitClass::Datacenter => {
                badges_list.push(("Datacenter only", BadgeTone::Datacenter));
            }
            ExitClass::Any => {}
        }
    }
    let badge_font = 10.5;
    let badge_pad = 6.0;
    let badge_gap = 6.0;
    let badge_heights = 19.0;
    // Cap badges to the card width: drop trailing badges that would
    // overflow the right edge on narrow cards.
    let avail_badges_w = (right - left).max(0.0);
    let mut kept_w = 0.0f32;
    badges_list.retain(|(text, _)| {
        let w = badges::badge_width(painter, text, badge_font, badge_pad);
        let needed = kept_w + if kept_w > 0.0 { badge_gap } else { 0.0 } + w;
        if needed <= avail_badges_w {
            kept_w = needed;
            true
        } else {
            false
        }
    });
    let badges_w: f32 = badges_list
        .iter()
        .map(|(text, _)| badges::badge_width(painter, text, badge_font, badge_pad))
        .sum::<f32>()
        + badge_gap * badges_list.len().saturating_sub(1) as f32;
    let detail_max = (right
        - left
        - badges_w
        - if badges_list.is_empty() {
            0.0
        } else {
            badge_gap
        })
    .max(0.0);
    let detail_font = theme::font(theme::FONT_SM);
    let detail_shown =
        widgets::truncate_text(painter, &display.detail, detail_font.clone(), detail_max);
    let detail_w = if detail_shown.is_empty() {
        0.0
    } else {
        widgets::text_width(painter, &detail_shown, detail_font.clone())
    };
    if !detail_shown.is_empty() {
        painter.text(
            pos2(left, meta_y),
            Align2::LEFT_CENTER,
            detail_shown,
            detail_font,
            theme::TEXT_DIM,
        );
    }
    let mut bx = left
        + detail_w
        + if detail_w > 0.0 && !badges_list.is_empty() {
            badge_gap
        } else {
            0.0
        };
    for (text, tone) in badges_list {
        let w = badges::badge_width(painter, text, badge_font, badge_pad);
        badges::paint_badge(
            painter,
            pos2(bx, meta_y - badge_heights * 0.5),
            text,
            tone,
            badge_heights,
            badge_font,
            badge_pad,
        );
        bx += w + badge_gap;
    }

    let _ = tooltips::attach_tooltip(
        response.clone(),
        &format!("{}: {} — click to change", hop.label(), display.title),
    );
    if hovered {
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        response.clicked()
    } else {
        response.clicked()
    }
}

fn class_badge(class: NodeClass) -> (&'static str, BadgeTone) {
    match class {
        NodeClass::Residential => ("Residential", BadgeTone::Residential),
        NodeClass::Datacenter => ("Datacenter", BadgeTone::Datacenter),
        NodeClass::Unknown => ("Unknown", BadgeTone::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use eframe::egui::{Event, Modifiers, MouseWheelUnit, PointerButton, RawInput, Vec2, vec2};
    use nym_vpn_lib_types::{ExitPoint, VpnServiceConfig};

    fn key_event(key: egui::Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        }
    }

    fn run_connect_frame(
        ctx: &egui::Context,
        app: &mut NymLiteApp,
        screen: Rect,
        events: Vec<Event>,
        now: f64,
    ) {
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| show(app, ctx, now));
    }

    fn polyline_length(points: &[Pos2]) -> f32 {
        points
            .windows(2)
            .map(|pair| pair[0].distance(pair[1]))
            .sum()
    }

    #[test]
    fn connect_map_frame_uses_full_stage_width_and_is_clipped_by_stage() {
        let rect = Rect::from_min_size(pos2(0.0, 60.0), vec2(1280.0, 740.0));
        let (stage, map) = connect_stage_and_map(rect, 420.0, 800.0);

        // Width fills the stage minus 32px (legacy 1060px cap dropped); the
        // frame is not shrunk to fit the stage height (clipped by the stage).
        assert!((map.width() - 1248.0).abs() < 0.01);
        assert!((map.height() - 1248.0 / map::map_aspect()).abs() < 0.05);
        assert!(map.height() > stage.height());
        assert!((map.center().x - rect.center().x).abs() < 0.01);

        // Cover-fit anchor: 40% of the vertical overflow is cropped from
        // the top (60% at the bottom) so the empty southern ocean does not
        // sit as a dead band above the dock card, while bottom-of-view
        // markers stay clear of the dock.
        let content_h = stage.bottom() - rect.top() - 4.0;
        let overflow = map.height() - content_h;
        assert!((map.top() - (rect.top() + 4.0 - overflow * 0.40)).abs() < 0.01);
        assert!((map.bottom() - (stage.bottom() + overflow * 0.60)).abs() < 0.05);

        // Tall stage (narrow window): cover-fit grows the map to the stage
        // height instead of leaving empty bands above/below the world.
        let narrow = Rect::from_min_size(pos2(0.0, 60.0), vec2(800.0, 740.0));
        let (_, tall_map) = connect_stage_and_map(narrow, 700.0, 800.0);
        let tall_content_h = (700.0 + 10.0) - narrow.top() - 4.0;
        assert!((tall_map.height() - tall_content_h).abs() < 0.01);
        assert!(tall_map.width() > narrow.width() - 32.0);
        assert!(
            (stage.bottom() - 430.0).abs() < 0.01,
            "stage overlaps dock by 10px"
        );

        // Narrower window: 32px horizontal stage padding is respected.
        let (_, narrow_map) = connect_stage_and_map(narrow, 380.0, 800.0);
        assert!((narrow_map.width() - 768.0).abs() < 0.01);
        assert!((narrow_map.height() - 768.0 / map::map_aspect()).abs() < 0.05);

        // Short viewports use the same full width (no legacy 900px cap).
        let (_, short_map) = connect_stage_and_map(rect, 420.0, 720.0);
        assert!((short_map.width() - 1248.0).abs() < 0.01);
        assert!((short_map.height() - 1248.0 / map::map_aspect()).abs() < 0.05);
    }

    #[test]
    fn marker_anchor_offset_centers_pair_and_keeps_lowest_marker_visible() {
        // Stage content box: top 64 (4px pad below stage top 60), bottom 430.
        let stage = Rect::from_min_max(pos2(0.0, 60.0), pos2(1280.0, 430.0));
        // Cover-fit map overflows: top cropped 40% of the overflow.
        let map_rect = Rect::from_min_max(pos2(-100.0, -50.0), pos2(1380.0, 800.0));
        // No markers: no shift.
        assert_eq!(marker_anchor_offset(map_rect, stage, &[]), 0.0);
        // Pair midpoint above the 45% line (content center 64+366*0.45=228.7):
        // markers at 140/220 (mid 180) shift down by ~48.7, within coverage.
        let dy = marker_anchor_offset(map_rect, stage, &[140.0, 220.0]);
        assert!((dy - 48.7).abs() < 0.1, "dy={dy}");
        // Wide pair (100/420): centering alone (dy=-31.3) would leave the
        // lowest marker at 389, inside the fade (top = 430-80=350), so the
        // marker clamp pulls it up to dy=-86 — but that would clip the top
        // marker above the stage, so the hard-clip override wins instead:
        // top pin at content_top+16 (dy=-20), bottom pin at 400 sits in the
        // fade but stays on stage above the dock.
        let dy = marker_anchor_offset(map_rect, stage, &[100.0, 420.0]);
        assert!((dy - (-20.0)).abs() < 0.01, "dy={dy}");
        // Coverage clamp: a huge desired shift stops at the coverage edge
        // (map top may rise only to content top 64: dy_max = 64-(-50)=114).
        let dy = marker_anchor_offset(map_rect, stage, &[0.0, 10.0]);
        assert!((dy - 114.0).abs() < 0.01, "dy={dy}");
        // Top-marker clamp may exceed coverage: pair at -100/150 needs
        // dy = 64+7+9-(-100) = 180 to bring the top marker on-screen,
        // past the coverage edge of 114 (bottom coverage still holds).
        let dy = marker_anchor_offset(map_rect, stage, &[-100.0, 150.0]);
        assert!((dy - 180.0).abs() < 0.01, "dy={dy}");
        // Exact-fit map (no overflow): no shift possible.
        let tight = Rect::from_min_max(pos2(0.0, 64.0), pos2(1280.0, 430.0));
        assert_eq!(marker_anchor_offset(tight, stage, &[100.0, 200.0]), 0.0);
    }

    #[test]
    fn route_arc_matches_legacy_dash_pattern_and_gradient() {
        let map_rect = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 668.0));
        let from = pos2(250.0, 240.0);
        let to = pos2(780.0, 310.0);
        let (_, _, total) = sample_route_curve(from, to, map_rect);
        assert!(total > 400.0);

        {
            let dashes = route_dash_polylines(from, to, map_rect, false);
            assert!(
                dashes.len() >= 20,
                "entry<->exit route arc must render (got {})",
                dashes.len()
            );
            // Starts at the entry marker centre, exactly like the SVG path
            // (markers are painted on top; there is no clearance gap hack).
            assert!(dashes[0][0].distance(from) < 0.05);
            assert!(
                dashes
                    .iter()
                    .all(|dash| polyline_length(dash) <= ROUTE_DASH_ON + 0.15),
                "each dash is at most 2px of arc"
            );
            assert!(
                dashes.iter().filter(|d| polyline_length(d) > 1.5).count() >= 20,
                "full-length 2px dashes must be present"
            );
        }

        // The arc is static (no flow animation): repeated calls without a
        // time input produce the identical pattern.
        let again = route_dash_polylines(from, to, map_rect, false);
        let idle = route_dash_polylines(from, to, map_rect, false);
        assert_eq!(again.len(), idle.len());
        for (a, b) in again.iter().zip(idle.iter()) {
            assert!((a[0] - b[0]).length() < 0.05);
        }

        // Disconnected (`split`): end stubs only, with a clear middle gap.
        let split_intervals = route_dash_intervals(total, true);
        assert!(!split_intervals.is_empty());
        assert!(
            split_intervals
                .iter()
                .all(|&(a, b)| b <= total * 0.37 || a >= total * 0.63),
            "split arc must leave the middle of the route undrawn: {split_intervals:?}"
        );
        assert!(
            split_intervals[0].0 < 0.05,
            "first stub starts at the entry"
        );
        assert!(
            split_intervals.last().unwrap().1 > total - 0.05,
            "last stub ends at the exit"
        );
        let split_dashes = route_dash_polylines(from, to, map_rect, true);
        assert!(!split_dashes.is_empty());
        assert!(split_dashes.len() < idle.len());

        // Degenerate map rect draws nothing.
        let empty_map = Rect::from_min_size(Pos2::ZERO, vec2(0.0, 0.0));
        assert!(route_dash_polylines(from, to, empty_map, false).is_empty());

        // Gradient runs along the straight entry->exit vector, matching SVG
        // userSpaceOnUse (#14e76f at the entry -> #a78bfa at the exit, .9).
        let start = route_gradient_color(from, to, from);
        let end = route_gradient_color(from, to, to);
        assert_eq!(start, Color32::from_rgba_unmultiplied(20, 231, 111, 230));
        assert_eq!(end, Color32::from_rgba_unmultiplied(167, 139, 250, 230));
    }

    #[test]
    fn route_card_height_matches_legacy_css_line_boxes() {
        // 2px border + 11 + 15.95 + 3 + 22.475 + 3 + 21 + 12 = 90.425px
        assert!((route_card_height() - 90.425).abs() < 0.05);
    }

    #[test]
    fn connect_map_ignores_pan_zoom_keys_wheel_drag_and_double_click() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let mut config = VpnServiceConfig::default();
        config.entry_point = EntryPoint::Random;
        config.exit_point = ExitPoint::Random;
        let (mut app, _commands, _events) = test_app(config);
        app.connect_route_key = Some((None, None));
        app.connect_view = Some(MapView::full());

        run_connect_frame(&ctx, &mut app, screen, Vec::new(), 1.0);
        let expected = Some(MapView::full());
        assert_eq!(app.connect_view, expected);
        assert!(app.anim.is_none());
        assert!(app.hovered.is_none());
        assert!(app.selected.is_none());

        // Wheel zoom + all legacy keyboard shortcuts while hovering the map.
        let map_pos = pos2(640.0, 250.0);
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![
                Event::PointerMoved(map_pos),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, 120.0),
                    modifiers: Modifiers::default(),
                },
                key_event(egui::Key::Plus),
                key_event(egui::Key::Minus),
                key_event(egui::Key::Num0),
                key_event(egui::Key::ArrowLeft),
                key_event(egui::Key::ArrowRight),
                key_event(egui::Key::ArrowUp),
                key_event(egui::Key::ArrowDown),
            ],
            1.016,
        );
        assert_eq!(
            app.connect_view, expected,
            "wheel/keys must not zoom or pan the Connect map"
        );
        assert!(app.anim.is_none());

        // Primary-button drag across the map.
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![
                Event::PointerMoved(map_pos),
                Event::PointerButton {
                    pos: map_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::default(),
                },
            ],
            1.03,
        );
        let drag_to = pos2(760.0, 300.0);
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![Event::PointerMoved(drag_to)],
            1.05,
        );
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![Event::PointerButton {
                pos: drag_to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }],
            1.06,
        );
        assert_eq!(
            app.connect_view, expected,
            "drag must not pan the Connect map"
        );
        assert!(app.anim.is_none());

        // Double-click zoom attempt.
        for step in 0..2 {
            let pos = pos2(620.0, 250.0);
            let press_at = 1.2 + step as f64 * 0.05;
            run_connect_frame(
                &ctx,
                &mut app,
                screen,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::default(),
                    },
                ],
                press_at,
            );
            run_connect_frame(
                &ctx,
                &mut app,
                screen,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::default(),
                }],
                press_at + 0.01,
            );
        }
        assert_eq!(
            app.connect_view, expected,
            "double-click must not zoom the Connect map"
        );
        assert!(app.anim.is_none());
    }

    fn located_gateway(id: &str, code: &str, lat: f64, lon: f64) -> Gateway {
        Gateway {
            identity_key: id.to_owned(),
            name: id.to_owned(),
            description: None,
            location: Some(nym_vpn_lib_types::Location {
                two_letter_iso_country_code: code.to_owned(),
                latitude: lat,
                longitude: lon,
                city: "City".to_owned(),
                region: String::new(),
                asn: None,
            }),
            last_probe: None,
            mixnet_performance: None,
            bridge_params: None,
            performance: None,
            exit_ipv4s: Vec::new(),
            exit_ipv6s: Vec::new(),
            build_version: None,
            lewes_protocol_details: None,
            node_family_name: None,
        }
    }

    fn scored_gateway(id: &str, code: &str, score: nym_vpn_lib_types::Score) -> Gateway {
        let mut gw = located_gateway(id, code, 0.0, 0.0);
        gw.performance = Some(nym_vpn_lib_types::Performance {
            last_updated_utc: "2026-01-01T00:00:00Z".into(),
            score,
            mixnet_score: score,
            load: score,
            uptime_percentage_last_24_hours: 0.99,
        });
        gw
    }

    fn bare_view(kind: NodeKind, title: &str) -> NodeView<'static> {
        NodeView {
            kind,
            title: title.to_owned(),
            detail: String::new(),
            country_code: None,
            gateway: None,
        }
    }

    #[test]
    fn performance_detail_names_the_restriction() {
        let country = bare_view(NodeKind::Country, "Russian Federation");
        assert_eq!(
            performance_detail("exit", &country, Some(ExitClass::Residential)),
            "No exit gateway in Russian Federation with Residential only is fast enough right now."
        );
        assert_eq!(
            performance_detail("exit", &country, None),
            "No exit gateway in Russian Federation is fast enough right now."
        );
        let auto = bare_view(NodeKind::Auto, "Automatic");
        assert_eq!(
            performance_detail("entry", &auto, None),
            "No entry gateway is fast enough right now."
        );
        let gw = scored_gateway("gw1", "RU", nym_vpn_lib_types::Score::Low);
        let pinned = NodeView {
            kind: NodeKind::Gateway,
            title: "gw1".to_owned(),
            detail: String::new(),
            country_code: Some("RU".to_owned()),
            gateway: Some(&gw),
        };
        assert_eq!(
            performance_detail("exit", &pinned, None),
            "No exit gateway selected is fast enough right now."
        );
    }

    #[test]
    fn route_badges_pin_only_locations_favorites() {
        let gw = scored_gateway("gw1", "KR", nym_vpn_lib_types::Score::High);
        let none: std::collections::HashSet<String> = Default::default();
        // Displayed gateway, not a Locations favorite: class badge only.
        assert_eq!(
            route_badges(Some(&gw), &none, Hop::Exit),
            (false, Some(NodeClass::Unknown))
        );
        // Favorited for this hop: Pinned shows.
        let exit_fav: std::collections::HashSet<String> =
            [crate::screens::locations::favorite_key(
                Hop::Exit,
                &gw.identity_key,
            )]
            .into_iter()
            .collect();
        assert_eq!(
            route_badges(Some(&gw), &exit_fav, Hop::Exit),
            (true, Some(NodeClass::Unknown))
        );
        // Favorited for the other hop does not count.
        assert_eq!(
            route_badges(Some(&gw), &exit_fav, Hop::Entry),
            (false, Some(NodeClass::Unknown))
        );
        // No gateway named (whole-country, disconnected): no badges.
        assert_eq!(route_badges(None, &exit_fav, Hop::Exit), (false, None));
    }

    #[test]
    fn recovery_actions_match_the_failure_shape() {
        let exit_perf = ErrorStateReason::PerformantExitGatewayUnavailable;
        let actions = recovery_actions(Some(&exit_perf), Some(ExitClass::Residential));
        assert_eq!(
            actions,
            vec![
                (
                    "Connect with Any exit class",
                    RecoveryAction::ConnectWithAny,
                    true
                ),
                (
                    "Pick another exit",
                    RecoveryAction::OpenLocations(Hop::Exit),
                    false
                ),
            ]
        );
        // Any-class / pinned failures: pick another exit, never class-relax.
        let actions = recovery_actions(Some(&exit_perf), None);
        assert_eq!(actions[0].1, RecoveryAction::OpenLocations(Hop::Exit));
        assert_eq!(actions[1].1, RecoveryAction::RetryConnect);
        let entry_perf = ErrorStateReason::PerformantEntryGatewayUnavailable;
        let actions = recovery_actions(Some(&entry_perf), Some(ExitClass::Datacenter));
        assert_eq!(actions[0].1, RecoveryAction::OpenLocations(Hop::Entry));
        // Non-performance failures get no recovery buttons.
        assert!(recovery_actions(None, Some(ExitClass::Residential)).is_empty());
        assert!(
            recovery_actions(
                Some(&ErrorStateReason::SetDns),
                Some(ExitClass::Residential)
            )
            .is_empty()
        );
    }

    #[test]
    fn selection_all_slow_checks_only_matching_candidates() {
        use nym_vpn_lib_types::Score;
        let mut ru_view = bare_view(NodeKind::Country, "Russian Federation");
        ru_view.country_code = Some("RU".to_owned());
        let slow = vec![
            scored_gateway("a", "RU", Score::Low),
            scored_gateway("b", "RU", Score::Low),
        ];
        assert!(selection_all_slow(&ru_view, &slow, false, None));
        // One Medium gateway is enough to not warn.
        let mut mixed = slow.clone();
        mixed[1].performance.as_mut().unwrap().score = Score::Medium;
        assert!(!selection_all_slow(&ru_view, &mixed, false, None));
        // No candidates in a scoped (country) selection: warn — there is
        // nothing for the daemon to pick.
        let de_view = NodeView {
            country_code: Some("DE".to_owned()),
            ..bare_view(NodeKind::Country, "Germany")
        };
        assert!(selection_all_slow(&de_view, &slow, false, None));
        // Unfiltered Automatic with an empty (still loading) list: no warn.
        let auto = bare_view(NodeKind::Auto, "Automatic");
        assert!(!selection_all_slow(&auto, &[], false, None));
        // Unscored gateways count as slow.
        let unscored = vec![located_gateway("c", "RU", 0.0, 0.0)];
        assert!(selection_all_slow(&ru_view, &unscored, false, None));
        // Class filter excludes non-matching gateways; with none left in
        // the country that is itself the warning case.
        assert!(selection_all_slow(
            &ru_view,
            &slow,
            false,
            Some(ExitClass::Residential)
        ));
        // Address (private exit) selections never warn.
        let address = bare_view(NodeKind::Address, "Private exit");
        assert!(!selection_all_slow(&address, &slow, false, None));
    }

    #[test]
    fn snapshot_contextualizes_performance_errors_and_preflight() {
        use nym_vpn_lib_types::{Asn, AsnKind, GatewayType, Score};
        let mut config = VpnServiceConfig::default();
        config.exit_point = ExitPoint::Country {
            two_letter_iso_country_code: "RU".to_owned(),
        };
        let (mut app, _commands, _events) = test_app(config);
        app.exit_class_pref = ExitClass::Residential;
        let mut slow_ru = scored_gateway("ru1", "RU", Score::Low);
        slow_ru.location.as_mut().unwrap().asn = Some(Asn {
            asn: "AS64500".to_owned(),
            name: "Example Net".to_owned(),
            kind: AsnKind::Residential,
        });
        app.gateways.insert(GatewayType::Wg, vec![slow_ru]);

        // Disconnected + all matching exits slow: pre-flight hint, no error.
        let snap = take_snapshot(&app).expect("snapshot");
        assert!(snap.error.is_none());
        let hint = snap.preflight_hint.expect("preflight hint");
        assert!(hint.contains("slow"), "hint: {hint}");
        assert!(hint.contains("Any class"), "hint: {hint}");

        // Daemon performance error: contextual text + reason retained.
        app.tunnel = Some(TunnelState::Error(
            ErrorStateReason::PerformantExitGatewayUnavailable,
        ));
        let snap = take_snapshot(&app).expect("snapshot");
        assert_eq!(
            snap.error_reason,
            Some(ErrorStateReason::PerformantExitGatewayUnavailable)
        );
        let text = snap.error.expect("error text");
        assert!(text.contains("Residential only"), "error: {text}");
        assert!(snap.preflight_hint.is_none());
    }

    #[test]
    fn connect_map_autoframes_when_route_markers_change() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let mut config = VpnServiceConfig::default();
        config.entry_point = EntryPoint::Country {
            two_letter_iso_country_code: "DE".to_owned(),
        };
        config.exit_point = ExitPoint::Country {
            two_letter_iso_country_code: "FR".to_owned(),
        };
        let (mut app, _commands, _events) = test_app(config);
        app.gateways.insert(
            nym_vpn_lib_types::GatewayType::Wg,
            vec![
                located_gateway("entry-de", "DE", 50.0, 10.0),
                located_gateway("exit-fr", "FR", 48.0, 2.0),
            ],
        );
        // Stale framing from a previous (empty) route must be replaced.
        app.connect_route_key = Some((None, None));
        app.connect_view = Some(MapView::full());

        run_connect_frame(&ctx, &mut app, screen, Vec::new(), 1.0);

        let expected = view_for_points(&[map::project(50.0, 10.0), map::project(48.0, 2.0)]);
        assert_ne!(expected, MapView::full(), "route framing must zoom in");
        assert_eq!(app.connect_view, Some(expected));
        assert_eq!(
            app.connect_route_key,
            Some((Some((50.0, 10.0, false)), Some((48.0, 2.0, false))))
        );
    }

    #[test]
    fn clicking_exit_marker_opens_locations_at_exit_hop() {
        let ctx = egui::Context::default();
        let screen_rect = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let mut config = VpnServiceConfig::default();
        config.entry_point = EntryPoint::Country {
            two_letter_iso_country_code: "DE".to_owned(),
        };
        config.exit_point = ExitPoint::Country {
            two_letter_iso_country_code: "FR".to_owned(),
        };
        let (mut app, _commands, _events) = test_app(config);
        app.gateways.insert(
            nym_vpn_lib_types::GatewayType::Wg,
            vec![
                located_gateway("entry-de", "DE", 50.0, 10.0),
                located_gateway("exit-fr", "FR", 48.0, 2.0),
            ],
        );

        // Replicate the stage geometry `show` computes (disconnected, no
        // error banner) to locate the exit marker on screen.
        let mut seg_h = 0.0;
        let probe_input = RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        };
        let _ = ctx.run(probe_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seg_h = segmented::segmented_size(ui.painter(), &MODE_OPTIONS).y;
            });
        });
        let mut content_h = HEAD_H + SUB_GAP + SUB_H;
        content_h += ROUTE_MARGIN + route_card_height();
        content_h += CTA_MARGIN + CTA_H;
        content_h += MODE_MARGIN + MODE_RULE_AND_PAD + seg_h;
        let card_h = CARD_BORDER * 2.0 + CARD_PAD_TOP + content_h + CARD_PAD_BOTTOM;
        let card_top = screen_rect.bottom() - 20.0 - card_h;
        let (stage_rect, mut map_rect) = connect_stage_and_map(screen_rect, card_top, 800.0);
        let view = view_for_points(&[map::project(50.0, 10.0), map::project(48.0, 2.0)]);
        let entry_marker = RouteMarker {
            hop: Hop::Entry,
            lat: 50.0,
            lon: 10.0,
            code: Some("DE".to_owned()),
            name: "Germany".to_owned(),
            ghost: false,
        };
        let exit_marker = RouteMarker {
            hop: Hop::Exit,
            lat: 48.0,
            lon: 2.0,
            code: Some("FR".to_owned()),
            name: "France".to_owned(),
            ghost: false,
        };
        // Mirror show(): baseline projection, then the marker-anchor shift.
        let (entry_pos, exit_pos) =
            markers_screen_points(map_rect, view, Some(&entry_marker), Some(&exit_marker));
        let marker_ys: Vec<f32> = [entry_pos, exit_pos]
            .iter()
            .flatten()
            .map(|p| p.y)
            .collect();
        let dy = marker_anchor_offset(map_rect, stage_rect, &marker_ys);
        if dy.abs() > 0.01 {
            map_rect = map_rect.translate(vec2(0.0, dy));
        }
        let (_entry_pos, exit_pos) =
            markers_screen_points(map_rect, view, Some(&entry_marker), Some(&exit_marker));
        let exit_pos = exit_pos.expect("exit marker must project inside the map");

        // Initial frame registers the marker interaction; then click it.
        run_connect_frame(&ctx, &mut app, screen_rect, Vec::new(), 1.0);
        assert_eq!(app.screen, crate::app::Screen::Connect);
        run_connect_frame(
            &ctx,
            &mut app,
            screen_rect,
            vec![
                Event::PointerMoved(exit_pos),
                Event::PointerButton {
                    pos: exit_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::default(),
                },
            ],
            1.05,
        );
        run_connect_frame(
            &ctx,
            &mut app,
            screen_rect,
            vec![Event::PointerButton {
                pos: exit_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }],
            1.06,
        );

        assert_eq!(app.screen, crate::app::Screen::Locations);
        assert_eq!(app.locations_hop, Hop::Exit);
    }

    #[test]
    fn overlapping_markers_are_nudged_1p8_percent_apart() {
        let map_rect = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 500.0));
        let view = MapView::full();
        let entry = RouteMarker {
            hop: Hop::Entry,
            lat: 48.0,
            lon: 2.0,
            code: Some("FR".to_owned()),
            name: "entry".to_owned(),
            ghost: false,
        };
        // 3.6 degrees of longitude = 1% of the full-world view width.
        let exit = RouteMarker {
            hop: Hop::Exit,
            lat: 48.0,
            lon: 5.6,
            code: Some("FR".to_owned()),
            name: "exit".to_owned(),
            ghost: false,
        };
        let (entry_pos, exit_pos) =
            markers_screen_points(map_rect, view, Some(&entry), Some(&exit));
        let (entry_pos, exit_pos) = (
            entry_pos.expect("entry marker"),
            exit_pos.expect("exit marker"),
        );

        // Un-nudged screen x of each marker under the full-world view.
        let unnudged = |lon: f64| {
            let p = map::project(48.0, lon as f32);
            (p.x - view.x) / view.width * map_rect.width()
        };
        // 1.8% of the 1000px map width each way.
        assert!((entry_pos.x - (unnudged(2.0) - 18.0)).abs() < 0.5);
        assert!((exit_pos.x - (unnudged(5.6) + 18.0)).abs() < 0.5);
        assert!(
            (entry_pos.y - exit_pos.y).abs() < 0.5,
            "same latitude stays aligned"
        );
    }

    #[test]
    fn ensure_route_fits_keeps_wrapped_us_au_pair_visible() {
        // Live geometry (175% DPI): logical window ~1067x711, stage
        // 1053x306 below the top bar, dock card top at y=356. Entry/exit
        // are the real US/AU country-centroid markers.
        let rect = Rect::from_min_max(pos2(0.0, 60.0), pos2(1067.0, 660.0));
        let (stage_rect, map_rect) = connect_stage_and_map(rect, 356.0, 711.0);
        let entry = RouteMarker {
            hop: Hop::Entry,
            lat: 41.106824561403506,
            lon: -97.59323859649123,
            code: Some("US".to_owned()),
            name: "entry".to_owned(),
            ghost: false,
        };
        let exit = RouteMarker {
            hop: Hop::Exit,
            lat: -33.86828461538461,
            lon: 151.20423076923078,
            code: Some("AU".to_owned()),
            name: "exit".to_owned(),
            ghost: false,
        };
        let entry_pt = map::project(entry.lat as f32, entry.lon as f32);
        let exit_pt =
            map::wrap_point_near(map::project(exit.lat as f32, exit.lon as f32), entry_pt.x);
        let view0 = map::view_for_points(&[entry_pt, exit_pt]);
        let fitted = ensure_route_fits(view0, stage_rect, entry_pt, exit_pt);
        let (map_rect2, e, x) =
            project_and_anchor(map_rect, stage_rect, fitted, Some(&entry), Some(&exit));
        let _ = map_rect2;
        let (e, x) = (e.expect("entry on screen"), x.expect("exit on screen"));
        // Both pins must be inside the hard stage clip (pin radius inset);
        // for this tall span the exit pin may sit in the bottom fade.
        let inside = |p: Pos2| {
            p.x >= stage_rect.left() + MARKER_PIN_RADIUS
                && p.x <= stage_rect.right() - MARKER_PIN_RADIUS
                && p.y >= stage_rect.top() + MARKER_PIN_RADIUS
                && p.y <= stage_rect.bottom() - MARKER_PIN_RADIUS
        };
        assert!(
            inside(e),
            "entry {e:?} outside stage {stage_rect:?}, view {fitted:?}"
        );
        assert!(
            inside(x),
            "exit {x:?} outside stage {stage_rect:?}, view {fitted:?}"
        );
        // Arc endpoints are the projected (possibly wrapped-copy) points:
        // both must be the wrapped pair, i.e. close in x, not across the map.
        assert!((e.x - x.x).abs() < stage_rect.width() * 0.6);
    }
}
