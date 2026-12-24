//! Phase 5 Windows shell integration.
//!
//! This module owns process startup (`run`), the hidden tray/message window,
//! single-instance guard, window geometry persistence, autostart, file
//! logging, external links, tray balloons and the startup error screen.
//! `app.rs` only calls [`before_update`] / [`after_update`] / [`shutdown`] at
//! the marked Phase 5 hook points.

pub mod autostart;
pub mod daemon_install;
pub mod external;
pub mod logger;
pub mod native;
pub mod notifications;
pub mod single_instance;
pub mod startup;
pub mod tray;
pub mod window_state;

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use nym_vpn_lib_types::TunnelState;

use crate::app::{NymLiteApp, Screen};
use crate::bridge::DaemonState;
use crate::nodes;
use crate::shell::notifications::{Balloon, TunnelPhase, transition_balloon};
use crate::shell::single_instance::{Claim, SingleInstanceGuard};
use crate::shell::startup::{StartupErrorAction, StartupMachine, StartupState};
use crate::shell::tray::{TrayAction, TrayHandle};
use crate::shell::window_state::{
    MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH, PersistedState, WindowState,
    close_window_decision, default_window_state, load_persisted, save_persisted,
    validate_window_state,
};

const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(750);
const QUIT_DISCONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
/// Upper bound for waiting on an in-flight connect/disconnect command before
/// forcing quit. The bridge's per-RPC timeout is 10 s; the extra 2 s margin
/// lets the command result reach the UI thread before the app exits.
const QUIT_BUSY_CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const QUIT_POLL: Duration = Duration::from_millis(100);

static LAUNCH_ON_STARTUP: AtomicBool = AtomicBool::new(false);
static SHELL_STATE: Mutex<Option<ShellState>> = Mutex::new(None);

/// Inputs that can change the tray menu model. Kept small and `Copy` so the
/// shell can skip both model allocation and the tray snapshot lock on frames
/// where nothing relevant changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrayMenuInputs {
    kind: nodes::TunnelKind,
    busy: bool,
    mode: nodes::VpnMode,
    status_label: &'static str,
}

struct TrayMenuCache {
    inputs: Option<TrayMenuInputs>,
}

impl TrayMenuCache {
    fn new() -> Self {
        Self { inputs: None }
    }

    /// Returns true (and records the new inputs) only when the menu-affecting
    /// state differs from the last built model.
    fn needs_rebuild(&mut self, inputs: TrayMenuInputs) -> bool {
        if self.inputs == Some(inputs) {
            return false;
        }
        self.inputs = Some(inputs);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitialWindowAction {
    Wait,
    Show,
}

/// BLOCKER 1: the window is created hidden for a flash-free first frame, then
/// shown once startup is `Ready` or whenever startup `Failed` so the Retry /
/// Quit error screen is always reachable. There is no implicit start-in-tray
/// mode.
fn initial_window_action(startup: &StartupState, shown: bool) -> InitialWindowAction {
    if shown {
        return InitialWindowAction::Wait;
    }
    match startup {
        StartupState::Starting { .. } => InitialWindowAction::Wait,
        StartupState::Ready | StartupState::Failed { .. } => InitialWindowAction::Show,
    }
}

/// Gates the native `ShowWindow` call for tray/second-instance show requests
/// until at least one frame has painted. The egui viewport `Visible(true)`
/// command path is still sent immediately and is processed after paint.
#[derive(Debug, Default)]
struct FirstPaintGate {
    painted: bool,
    pending_native_show: Option<bool>,
}

impl FirstPaintGate {
    /// Marks a painted-frame boundary (`cumulative_frame_nr > 0` means a
    /// previous update/paint cycle completed) and returns a deferred native
    /// show request once the first paint has happened.
    fn mark_frame(&mut self, cumulative_frame_nr: u64) -> Option<bool> {
        if cumulative_frame_nr > 0 {
            self.painted = true;
        }
        if self.painted {
            self.pending_native_show.take()
        } else {
            None
        }
    }

    /// Returns `Some(maximized)` when native `ShowWindow` may run now, or
    /// defers the request until first paint and returns `None`.
    fn request_native_show(&mut self, maximized: bool) -> Option<bool> {
        if self.painted {
            Some(maximized)
        } else {
            self.pending_native_show = Some(maximized);
            None
        }
    }

    /// Drops a deferred native show request (for example when the window is
    /// hidden to tray before the first frame has painted), so it cannot show
    /// the hidden window later.
    fn cancel_pending_show(&mut self) {
        self.pending_native_show = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitDecision {
    Wait,
    SendDisconnect,
    Finish,
}

/// Treats any daemon that is not reporting healthy (`Ok`) as gone for quit
/// purposes; if it is gone and the tunnel is already `Disconnected` there is
/// nothing to ask it to disconnect.
fn daemon_is_gone(daemon: Option<&DaemonState>) -> bool {
    !matches!(daemon, Some(DaemonState::Ok(_)))
}

/// Pure quit handshake:
/// - if a connect/disconnect command is still in flight (`busy_connect`), wait
///   for it to settle before deciding or exiting;
/// - otherwise disconnect unless the daemon is gone and the tunnel is already
///   `Disconnected` (including `Offline`/missing state as potentially active);
/// - once disconnect was sent, finish when the tunnel reports `Disconnected`
///   or the bounded grace deadline expires.
fn quit_decision(
    tunnel: Option<&TunnelState>,
    daemon_gone: bool,
    busy_connect: bool,
    disconnect_sent: bool,
    deadline_expired: bool,
) -> QuitDecision {
    if !disconnect_sent {
        if busy_connect {
            // The busy-connect wait is bounded: if the command ever wedges,
            // the quit deadline forces exit instead of repainting forever.
            return if deadline_expired {
                QuitDecision::Finish
            } else {
                QuitDecision::Wait
            };
        }
        if daemon_gone && matches!(tunnel, Some(TunnelState::Disconnected)) {
            return QuitDecision::Finish;
        }
        return QuitDecision::SendDisconnect;
    }
    if busy_connect && !deadline_expired {
        return QuitDecision::Wait;
    }
    if matches!(tunnel, Some(TunnelState::Disconnected)) || deadline_expired {
        QuitDecision::Finish
    } else {
        QuitDecision::Wait
    }
}

/// Deadline for the current quit phase: the bounded busy-connect wait before
/// Disconnect is sent, or the existing 2.5 s disconnect-hang grace afterwards.
fn quit_deadline_for(disconnect_sent: bool) -> Duration {
    if disconnect_sent {
        QUIT_DISCONNECT_TIMEOUT
    } else {
        QUIT_BUSY_CONNECT_TIMEOUT
    }
}

/// Sends the best-effort quit Disconnect at most once when a wedged
/// `busy_connect` forces Finish. Returns true only on that first send.
fn forced_finish_disconnect_once(
    disconnect_sent: &mut bool,
    busy_connect: bool,
    send: impl FnOnce(),
) -> bool {
    if !*disconnect_sent && busy_connect {
        *disconnect_sent = true;
        send();
        true
    } else {
        false
    }
}

/// Maps a tray Connect/Disconnect request onto the power action recomputed at
/// dispatch time, returning `None` if the menu was stale (tunnel state changed
/// while the popup was open) or the action is disabled while busy.
fn gated_tray_power_action(
    action: TrayAction,
    kind: nodes::TunnelKind,
    busy: bool,
) -> Option<nodes::PowerAction> {
    match (action, nodes::power_action(kind, busy)) {
        (TrayAction::Connect, nodes::PowerAction::Connect) => Some(nodes::PowerAction::Connect),
        (TrayAction::Disconnect, nodes::PowerAction::Disconnect) => {
            Some(nodes::PowerAction::Disconnect)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PhaseObservation {
    previous: Option<TunnelPhase>,
    next: TunnelPhase,
    balloon: Option<Balloon>,
}

/// Advances the last-observed tunnel phase. Resets to `None` when the tunnel
/// state disappears (daemon/bridge dropped) so the next state after recovery
/// is treated as a fresh first observation, and returns an observation only
/// when the phase was first seen or changed.
fn observe_tunnel_phase(
    last_phase: &mut Option<TunnelPhase>,
    tunnel: Option<&TunnelState>,
    detail: &str,
) -> Option<PhaseObservation> {
    let Some(next) = TunnelPhase::from_tunnel(tunnel) else {
        *last_phase = None;
        return None;
    };
    match *last_phase {
        None => {
            *last_phase = Some(next);
            Some(PhaseObservation {
                previous: None,
                next,
                balloon: None,
            })
        }
        Some(previous) if previous != next => {
            let balloon = transition_balloon(Some(previous), next, detail);
            *last_phase = Some(next);
            Some(PhaseObservation {
                previous: Some(previous),
                next,
                balloon,
            })
        }
        Some(_) => None,
    }
}

/// m2: only mark the one-time close-to-tray hint as shown after a successful
/// balloon delivery; otherwise the next close can try again.
fn record_tray_hint_delivery(persisted: &mut PersistedState, delivered: bool) -> bool {
    if delivered {
        persisted.tray_hint_shown = true;
    }
    persisted.tray_hint_shown
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingRestoreRescale {
    geometry: WindowState,
    applied_dpi: u32,
}

/// Decides whether the one-shot restore settle frame should re-apply the
/// saved geometry. Maximized restores are left alone: their client rect is the
/// monitor work area, not the saved normal size, so comparing/re-applying the
/// normal rect there would perturb or unmaximize the window. For normal
/// restores, re-apply only when the DPI changed since the initial move or the
/// physical client size no longer matches the persisted physical client size.
fn should_reapply_restored_geometry(
    geometry: WindowState,
    applied_dpi: u32,
    current_dpi: u32,
    window_maximized: bool,
    current_client_size: Option<(i32, i32)>,
) -> bool {
    if geometry.maximized || window_maximized {
        return false;
    }
    let size_matches = current_client_size == Some((geometry.width, geometry.height));
    current_dpi != applied_dpi || !size_matches
}

struct ShellState {
    persisted: PersistedState,
    startup: StartupMachine,
    main_hwnd: Option<isize>,
    tray: Option<TrayHandle>,
    allow_close: bool,
    window_shown: bool,
    initial_maximized: bool,
    restore_geometry: Option<WindowState>,
    restore_geometry_applied: bool,
    restore_rescale: Option<PendingRestoreRescale>,
    first_paint: FirstPaintGate,
    tray_menu_cache: TrayMenuCache,
    quitting: bool,
    quit_disconnect_sent: bool,
    quit_deadline: Option<Instant>,
    last_window_save_at: Instant,
    last_phase: Option<TunnelPhase>,
    last_status_label: Option<String>,
    simulated_failure_once: bool,
}

impl ShellState {
    fn new(persisted: PersistedState) -> Self {
        let initial_maximized = persisted.window.is_some_and(|window| window.maximized);
        Self {
            restore_geometry: persisted.window,
            persisted,
            startup: StartupMachine::new(),
            main_hwnd: None,
            tray: None,
            allow_close: false,
            window_shown: false,
            initial_maximized,
            restore_geometry_applied: false,
            restore_rescale: None,
            first_paint: FirstPaintGate::default(),
            tray_menu_cache: TrayMenuCache::new(),
            quitting: false,
            quit_disconnect_sent: false,
            quit_deadline: None,
            last_window_save_at: Instant::now(),
            last_phase: None,
            last_status_label: None,
            simulated_failure_once: false,
        }
    }

    fn persist(&self) {
        if let Err(err) = save_persisted(&self.persisted) {
            logger::warn(&format!("could not persist shell state: {err}"));
        }
    }

    fn initialize(
        &mut self,
        app: &mut NymLiteApp,
        ctx: &egui::Context,
        hwnd: isize,
    ) -> Result<(), String> {
        // Apply the dark frame before anything can show the window (including
        // the simulated failure error screen).
        native::apply_dark_titlebar(hwnd);
        tray::set_main_hwnd(hwnd);

        if std::env::var_os("NYMLITE_SIMULATE_STARTUP_FAILURE").is_some()
            && !self.simulated_failure_once
        {
            self.simulated_failure_once = true;
            return Err(
                "Simulated startup failure. Retry will continue with normal initialization."
                    .to_owned(),
            );
        }

        let tray_handle = TrayHandle::create(ctx)?;
        self.tray = Some(tray_handle);

        // Non-fatal: upgrade a legacy Run entry when the final sibling exists,
        // then report the effective state. A failed upgrade falls back to a
        // plain read so the toggle stays accurate.
        match autostart::upgrade_legacy_autostart() {
            Ok(autostart::LaunchEntryUpgrade::Upgraded) => {
                LAUNCH_ON_STARTUP.store(true, Ordering::SeqCst);
                logger::info(
                    "launch with Windows: upgraded legacy nymlite-desktop.exe entry to NymLite.exe",
                );
            }
            Ok(autostart::LaunchEntryUpgrade::Unchanged(matched)) => {
                LAUNCH_ON_STARTUP.store(matched.is_enabled(), Ordering::SeqCst);
                logger::info(&format!("launch with Windows: {}", matched.label()));
            }
            Err(err) => {
                logger::warn(&format!(
                    "could not upgrade legacy launch-with-windows value: {err}"
                ));
                match autostart::is_launch_enabled() {
                    Ok(matched) => {
                        LAUNCH_ON_STARTUP.store(matched.is_enabled(), Ordering::SeqCst);
                        logger::info(&format!("launch with Windows: {}", matched.label()));
                    }
                    Err(read_err) => {
                        LAUNCH_ON_STARTUP.store(false, Ordering::SeqCst);
                        logger::warn(&format!(
                            "could not read launch-with-windows value: {read_err}"
                        ));
                    }
                }
            }
        }

        self.sync_tray(app, ctx);
        logger::info("Windows shell initialized (tray, single-instance window, logging)");
        Ok(())
    }

    /// Re-applies the persisted physical client geometry on the frame after
    /// the initial move if Windows/winit rescaled it on `WM_DPICHANGED`.
    /// Maximized restores are skipped. Runs once per restore and then stays
    /// idle.
    fn settle_restore_rescale(&mut self) {
        self.settle_restore_rescale_with(
            native::window_dpi,
            native::is_maximized,
            native::client_size,
            |hwnd, geometry| {
                native::apply_window_geometry(hwnd, geometry);
            },
        );
    }

    fn settle_restore_rescale_with(
        &mut self,
        window_dpi: impl Fn(isize) -> u32,
        is_maximized: impl Fn(isize) -> bool,
        client_size: impl Fn(isize) -> Option<(i32, i32)>,
        mut apply: impl FnMut(isize, WindowState),
    ) {
        let Some(pending) = self.restore_rescale.take() else {
            return;
        };
        let Some(hwnd) = self.main_hwnd else {
            return;
        };
        let current_dpi = window_dpi(hwnd);
        if should_reapply_restored_geometry(
            pending.geometry,
            pending.applied_dpi,
            current_dpi,
            is_maximized(hwnd),
            client_size(hwnd),
        ) {
            apply(hwnd, pending.geometry);
            logger::info("re-applied restored window geometry after DPI transition");
        }
    }

    fn request_initial_window_visible(&mut self, ctx: &egui::Context) {
        let maximized = self.initial_maximized;
        self.initial_maximized = false;
        if maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        // Do not call native ShowWindow here: eframe keeps the window hidden
        // until its first frame has painted (clear_color matches the theme),
        // so the explicit Visible(true) request takes effect flash-free.
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.window_shown = true;
        logger::info("main window shown");
    }

    fn ensure_initial_window_visible(&mut self, ctx: &egui::Context) {
        if initial_window_action(self.startup.state(), self.window_shown)
            == InitialWindowAction::Show
        {
            self.request_initial_window_visible(ctx);
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        let maximized = self.initial_maximized;
        self.initial_maximized = false;
        if maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        match self.first_paint.request_native_show(maximized) {
            Some(maximized) => {
                if let Some(hwnd) = self.main_hwnd {
                    native::show_and_focus(hwnd, maximized);
                }
            }
            None => {
                // Native ShowWindow is deferred until the first frame has
                // painted; the viewport Visible command path below still
                // runs and is handled by eframe after paint.
                ctx.request_repaint();
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.window_shown = true;
        logger::info("main window shown");
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        self.first_paint.cancel_pending_show();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        logger::info("main window hidden to tray");
    }

    fn window_visible(&self) -> bool {
        self.main_hwnd.is_some_and(native::is_window_visible)
    }

    fn process_tray_actions(&mut self, app: &mut NymLiteApp, ctx: &egui::Context) {
        for action in tray::drain_actions() {
            match action {
                TrayAction::ToggleWindow => {
                    if self.window_visible() {
                        self.hide_window(ctx);
                    } else {
                        self.show_window(ctx);
                    }
                }
                TrayAction::ShowWindow => self.show_window(ctx),
                TrayAction::HideWindow => {
                    self.hide_window(ctx);
                    if let Some(hwnd) = self.main_hwnd {
                        native::hide_window(hwnd);
                    }
                }
                TrayAction::ShowConnect => {
                    app.screen = Screen::Connect;
                    self.show_window(ctx);
                }
                TrayAction::ShowLocations => {
                    let hop = app.locations_hop;
                    app.open_locations(hop);
                    self.show_window(ctx);
                }
                TrayAction::ShowSettings => {
                    app.screen = Screen::Settings;
                    self.show_window(ctx);
                }
                TrayAction::Connect => {
                    let kind = nodes::tunnel_kind(app.tunnel.as_ref());
                    match gated_tray_power_action(TrayAction::Connect, kind, app.busy_connect) {
                        Some(nodes::PowerAction::Connect) => {
                            logger::info("tray action: connect");
                            app.connect();
                        }
                        _ => logger::info("tray connect ignored (stale or busy state)"),
                    }
                }
                TrayAction::Disconnect => {
                    let kind = nodes::tunnel_kind(app.tunnel.as_ref());
                    match gated_tray_power_action(TrayAction::Disconnect, kind, app.busy_connect) {
                        Some(nodes::PowerAction::Disconnect) => {
                            logger::info("tray action: disconnect");
                            app.disconnect();
                        }
                        _ => logger::info("tray disconnect ignored (stale or busy state)"),
                    }
                }
                TrayAction::Quit => self.begin_quit(ctx),
            }
        }
    }

    fn begin_quit(&mut self, ctx: &egui::Context) {
        if self.quitting || self.allow_close {
            return;
        }
        self.save_window(ctx);
        self.quitting = true;
        self.quit_disconnect_sent = false;
        // Bound the whole quit handshake, including a wedged busy_connect.
        self.quit_deadline = Some(Instant::now() + quit_deadline_for(false));
        logger::info("quit requested");
        ctx.request_repaint_after(QUIT_POLL);
    }

    fn poll_quit(&mut self, app: &mut NymLiteApp, ctx: &egui::Context) -> bool {
        if !self.quitting {
            return false;
        }
        let expired = self
            .quit_deadline
            .is_some_and(|deadline| Instant::now() >= deadline);
        let decision = quit_decision(
            app.tunnel.as_ref(),
            daemon_is_gone(app.daemon.as_ref()),
            app.busy_connect,
            self.quit_disconnect_sent,
            expired,
        );
        match decision {
            QuitDecision::Wait => {
                ctx.request_repaint_after(QUIT_POLL);
                false
            }
            QuitDecision::SendDisconnect => {
                logger::info("quit requested from tray; disconnecting tunnel");
                self.quit_disconnect_sent = true;
                self.quit_deadline = Some(Instant::now() + quit_deadline_for(true));
                if !app.busy_connect {
                    app.disconnect();
                }
                ctx.request_repaint_after(QUIT_POLL);
                false
            }
            QuitDecision::Finish => {
                let busy = app.busy_connect;
                if forced_finish_disconnect_once(&mut self.quit_disconnect_sent, busy, || {
                    logger::info("quit forced while busy; sending best-effort Disconnect");
                    app.disconnect_for_quit();
                }) {
                    logger::info("quit finished without waiting for best-effort Disconnect");
                }
                self.finish_quit(ctx, "quit complete");
                true
            }
        }
    }

    fn finish_quit(&mut self, ctx: &egui::Context, reason: &str) {
        self.quitting = false;
        self.allow_close = true;
        self.save_window(ctx);
        logger::info(reason);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn save_window(&mut self, ctx: &egui::Context) {
        if let Some(mut candidate) = current_window_state(ctx) {
            if candidate.maximized
                && let Some(previous) = self.persisted.window
            {
                candidate = WindowState {
                    maximized: true,
                    ..previous
                };
            }
            self.persisted.window = Some(candidate);
        }
        self.persist();
        self.last_window_save_at = Instant::now();
    }

    fn save_window_if_due(&mut self, ctx: &egui::Context) {
        let Some(mut candidate) = current_window_state(ctx) else {
            return;
        };
        // Keep the last normal bounds while maximized so un-maximizing after a
        // restart returns to the user's chosen size instead of the screen size.
        if candidate.maximized
            && let Some(previous) = self.persisted.window
        {
            candidate = WindowState {
                maximized: true,
                ..previous
            };
        }
        if self.persisted.window == Some(candidate) {
            return;
        }
        let immediate = self.persisted.window.is_none()
            || self.last_window_save_at.elapsed() >= WINDOW_SAVE_DEBOUNCE;
        if immediate {
            self.persisted.window = Some(candidate);
            self.persist();
            self.last_window_save_at = Instant::now();
        } else {
            let remaining = WINDOW_SAVE_DEBOUNCE.saturating_sub(self.last_window_save_at.elapsed());
            ctx.request_repaint_after(remaining.max(Duration::from_millis(16)));
        }
    }

    fn sync_tray(&mut self, app: &NymLiteApp, _ctx: &egui::Context) {
        let kind = nodes::tunnel_kind(app.tunnel.as_ref());
        let inputs = TrayMenuInputs {
            kind,
            busy: app.busy_connect,
            mode: app.mode(),
            status_label: app.status.label,
        };
        if self.tray_menu_cache.needs_rebuild(inputs) {
            let model = tray::menu_model(inputs.kind, inputs.busy, inputs.mode, &app.status);
            tray::set_menu_model(model);
        }

        let status_label_changed = self.last_status_label.as_deref() != Some(app.status.label);
        if status_label_changed {
            logger::info(&format!("status: {}", app.status.label));
            self.last_status_label = Some(app.status.label.to_owned());
        }

        let icon = tray::tray_icon_kind(app.tunnel.as_ref(), app.daemon.as_ref());
        let tooltip = tray::tray_tooltip(&app.status);
        let recreated = tray::take_taskbar_recreated();
        if let Some(tray_handle) = self.tray.as_mut() {
            if recreated {
                let ok = tray_handle.readd();
                if !ok {
                    logger::warn("could not re-add tray icon after Explorer restart");
                } else {
                    logger::info("tray icon re-added after Explorer restart");
                }
            }
            if !tray_handle.update(icon, &tooltip) {
                logger::warn("tray icon/tooltip update failed");
            }
        }
    }

    fn update_notifications(&mut self, app: &NymLiteApp) {
        let Some(observation) = observe_tunnel_phase(
            &mut self.last_phase,
            app.tunnel.as_ref(),
            &app.status.detail,
        ) else {
            return;
        };
        match observation.previous {
            None => {
                logger::info(&format!("tunnel state: {:?}", observation.next));
            }
            Some(previous) => {
                logger::info(&format!(
                    "tunnel state: {previous:?} -> {:?}",
                    observation.next
                ));
                if let Some(balloon) = observation.balloon {
                    let delivered = self
                        .tray
                        .as_ref()
                        .is_some_and(|tray_handle| tray_handle.notify(&balloon));
                    if delivered {
                        logger::info(&format!("notification: {}", balloon.title));
                    } else {
                        logger::warn(&format!("notification not shown: {}", balloon.title));
                    }
                }
            }
        }
    }
}

/// Reads the current window rect/size from egui's viewport info and converts
/// it from the window's logical points to physical pixels, matching the
/// coordinate space used for monitor work areas and persisted geometry.
fn current_window_state(ctx: &egui::Context) -> Option<WindowState> {
    let (viewport, pixels_per_point) =
        ctx.input(|input| (input.viewport().clone(), input.pixels_per_point));
    if viewport.minimized == Some(true) {
        return None;
    }
    let outer = viewport.outer_rect?;
    let inner = viewport.inner_rect?;
    let candidate = window_state::physical_window_state(
        outer.min.x,
        outer.min.y,
        inner.width(),
        inner.height(),
        pixels_per_point,
        viewport.maximized.unwrap_or(false),
    )?;
    validate_window_state(candidate).then_some(candidate)
}

/// Entry point called by the thin `main.rs`.
pub fn run() -> eframe::Result {
    if let Err(err) = logger::init() {
        eprintln!("[nymlite] file logger unavailable: {err}");
    }
    logger::install_panic_hook();
    logger::info("NymLite starting");

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("NymLite.exe"));
    let _single_instance: Option<SingleInstanceGuard> = match single_instance::claim(&exe) {
        Ok(Claim::Acquired(guard)) => Some(guard),
        Ok(Claim::AlreadyRunning) => {
            logger::info("another instance is already running; focusing it");
            let focused = single_instance::focus_existing_instance();
            if !focused {
                logger::warn("existing instance did not respond to focus request");
            }
            logger::info("NymLite exiting (already running)");
            return Ok(());
        }
        Err(err) => {
            logger::warn(&format!("single-instance check failed: {err}"));
            None
        }
    };

    let mut persisted = load_persisted();
    window_state::ensure_dpi_awareness();
    let monitors = window_state::enumerate_monitors_physical();

    // Startup always begins centered on the primary monitor at its optimal
    // size for the current screen, regardless of the previous session's
    // placement. A previously maximized window stays maximized.
    let default_geometry = default_window_state(&monitors);
    let startup_geometry = WindowState {
        maximized: persisted.window.is_some_and(|state| state.maximized),
        ..default_geometry
    };
    persisted.window = Some(startup_geometry);
    let initial_scale = monitors
        .iter()
        .find(|monitor| monitor.primary)
        .map(|monitor| monitor.scale())
        .unwrap_or(1.0)
        .max(0.01);

    {
        let mut slot = match SHELL_STATE.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(ShellState::new(persisted));
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title(single_instance::APP_TITLE)
        .with_position([
            (default_geometry.x as f32 / initial_scale).max(0.0),
            (default_geometry.y as f32 / initial_scale).max(0.0),
        ])
        .with_inner_size([
            (default_geometry.width as f32 / initial_scale).max(1.0),
            (default_geometry.height as f32 / initial_scale).max(1.0),
        ])
        .with_min_inner_size([MIN_WIDTH as f32, MIN_HEIGHT as f32])
        .with_max_inner_size([MAX_WIDTH as f32, MAX_HEIGHT as f32])
        .with_visible(false)
        .with_icon(native::window_icon_data());

    let options = eframe::NativeOptions {
        viewport,
        centered: false,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        single_instance::APP_TITLE,
        options,
        Box::new(|cc| Ok(Box::new(NymLiteApp::new(cc)))),
    )
}

/// Phase 5 hook called at the start of `NymLiteApp::update`.
///
/// Returns `true` when the shell consumed the frame (startup error screen or
/// a close hidden to tray) so the regular UI should not be drawn.
pub fn before_update(app: &mut NymLiteApp, ctx: &egui::Context, frame: &eframe::Frame) -> bool {
    let mut slot = match SHELL_STATE.lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(state) = slot.as_mut() else {
        return false;
    };

    state.settle_restore_rescale();
    if let Some(maximized) = state.first_paint.mark_frame(ctx.cumulative_frame_nr())
        && let Some(hwnd) = state.main_hwnd
    {
        native::show_and_focus(hwnd, maximized);
    }

    if state.startup.should_attempt() {
        let hwnd = native::hwnd_from_frame(frame);
        state.startup.start_attempt();
        let result = match hwnd {
            Some(hwnd) => {
                state.main_hwnd = Some(hwnd);
                if !state.restore_geometry_applied {
                    if let Some(geometry) = state.restore_geometry.take() {
                        let applied_dpi = native::apply_window_geometry(hwnd, geometry);
                        state.restore_rescale = Some(PendingRestoreRescale {
                            geometry,
                            applied_dpi,
                        });
                    }
                    state.restore_geometry_applied = true;
                }
                state.initialize(app, ctx, hwnd)
            }
            None => Err("Could not obtain the native window handle.".to_owned()),
        };
        match result {
            Ok(()) => state.startup.succeed(),
            Err(message) => {
                logger::error(&format!("shell startup failed: {message}"));
                state.startup.fail(message);
            }
        }
    }
    if state.restore_rescale.is_some() {
        // Ensure the frame after the initial move runs so the deferred
        // rescale check can correct a WM_DPICHANGED size change.
        ctx.request_repaint();
    }

    if state.startup.error().is_some() {
        // Always show the window on the Failed path so Retry/Quit are visible.
        state.ensure_initial_window_visible(ctx);
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested || state.allow_close {
            state.allow_close = true;
            return true;
        }
        if let Some((message, attempt)) = state.startup.error() {
            match startup::show_startup_error(ctx, message, attempt) {
                StartupErrorAction::Retry => {
                    if state.startup.retry() {
                        logger::info("retrying shell startup");
                        ctx.request_repaint();
                    }
                }
                StartupErrorAction::Quit => {
                    state.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                StartupErrorAction::None => {}
            }
        }
        return true;
    }

    if !matches!(state.startup.state(), StartupState::Ready) {
        return true;
    }

    state.ensure_initial_window_visible(ctx);
    state.process_tray_actions(app, ctx);

    if state.poll_quit(app, ctx) {
        return true;
    }

    let close_requested = ctx.input(|input| input.viewport().close_requested());
    if close_requested {
        if state.allow_close {
            return true;
        }
        let policy =
            close_window_decision(false, state.tray.is_some(), state.persisted.tray_hint_shown);
        if let Some(policy) = policy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if policy.hide {
                state.save_window(ctx);
                state.hide_window(ctx);
                if policy.show_hint {
                    let hint = notifications::tray_hint_balloon();
                    let delivered = state
                        .tray
                        .as_ref()
                        .is_some_and(|tray_handle| tray_handle.notify(&hint));
                    record_tray_hint_delivery(&mut state.persisted, delivered);
                    if delivered {
                        state.persist();
                    }
                    logger::info(&format!(
                        "first close-to-tray hint {}",
                        if delivered {
                            "shown"
                        } else {
                            "could not be shown; will retry next close"
                        }
                    ));
                }
                return true;
            }
        }
    }

    false
}

/// Phase 5 hook called after each rendered frame (including bench and
/// onboarding early-return paths).
pub fn after_update(app: &NymLiteApp, ctx: &egui::Context) {
    let mut slot = match SHELL_STATE.lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(state) = slot.as_mut() else {
        return;
    };
    if !state.startup.is_ready() || state.allow_close {
        return;
    }
    state.sync_tray(app, ctx);
    state.update_notifications(app);
    state.save_window_if_due(ctx);
    if state.quitting {
        ctx.request_repaint_after(QUIT_POLL);
    }
}

/// Phase 5 hook called from `NymLiteApp::on_exit`.
pub fn shutdown() {
    let state = match SHELL_STATE.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(mut state) = state {
        // Dropping the tray removes the notification-area icon and destroys
        // the hidden window/icons. Logged once so the file log ends cleanly.
        drop(state.tray.take());
        logger::info("NymLite stopped");
    }
}

/// Whether the autostart Run value was enabled at shell init / last toggle.
pub fn launch_on_startup() -> bool {
    LAUNCH_ON_STARTUP.load(Ordering::SeqCst)
}

/// Settings "Launch with Windows" action. Updates the `HKCU\...\Run` value
/// and the cached toggle state; returns a safe, user-facing error string.
pub fn set_launch_on_startup(enabled: bool) -> Result<(), String> {
    match autostart::set_launch_enabled(enabled) {
        Ok(()) => {
            LAUNCH_ON_STARTUP.store(enabled, Ordering::SeqCst);
            logger::info(if enabled {
                "launch with Windows enabled"
            } else {
                "launch with Windows disabled"
            });
            Ok(())
        }
        Err(err) => {
            logger::warn(&format!("launch-with-windows toggle failed: {err}"));
            Err("Couldn't update Launch with Windows. Check the log for details.".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Command, DaemonInfo};
    use crate::shell::window_state::{
        DEFAULT_HEIGHT, DEFAULT_WIDTH, MonitorArea, clamp_window_state,
    };

    #[test]
    fn legacy_window_constants_match() {
        assert_eq!((DEFAULT_WIDTH, DEFAULT_HEIGHT), (1120, 740));
        assert_eq!((MIN_WIDTH, MIN_HEIGHT), (940, 620));
        assert_eq!((MAX_WIDTH, MAX_HEIGHT), (1680, 1150));
    }

    #[test]
    fn monitor_clamp_is_used_by_startup_geometry() {
        let monitors = vec![MonitorArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            dpi: 96,
            primary: true,
        }];
        let clamped = clamp_window_state(
            WindowState {
                x: 9000,
                y: -9000,
                width: 100,
                height: 100,
                maximized: true,
            },
            &monitors,
        );
        assert_eq!(clamped.width, MIN_WIDTH);
        assert_eq!(clamped.height, MIN_HEIGHT);
        assert_eq!(clamped.x, (1920 - MIN_WIDTH) / 2);
        assert_eq!(clamped.y, (1040 - MIN_HEIGHT) / 2);
        assert!(clamped.maximized);

        // Startup geometry is the screen-optimal centered size.
        let default = default_window_state(&monitors);
        assert_eq!((default.width, default.height), (1382, 853));
        assert_eq!(default.x, (1920 - (1382 + 16)) / 2);
        assert_eq!(default.y, (1040 - (853 + 39)) / 2);
    }

    #[test]
    fn initial_window_show_lifecycle_covers_ready_and_failed() {
        let mut machine = StartupMachine::new();
        assert_eq!(
            initial_window_action(machine.state(), false),
            InitialWindowAction::Wait
        );
        machine.start_attempt();
        assert_eq!(
            initial_window_action(machine.state(), false),
            InitialWindowAction::Wait
        );
        machine.succeed();
        assert_eq!(
            initial_window_action(machine.state(), false),
            InitialWindowAction::Show
        );
        // Once shown it is not re-shown on subsequent frames.
        assert_eq!(
            initial_window_action(machine.state(), true),
            InitialWindowAction::Wait
        );

        let mut failed = StartupMachine::new();
        failed.start_attempt();
        assert!(failed.fail("tray unavailable"));
        assert_eq!(
            initial_window_action(failed.state(), false),
            InitialWindowAction::Show
        );
        assert_eq!(
            initial_window_action(failed.state(), true),
            InitialWindowAction::Wait
        );
    }

    #[test]
    fn tray_menu_cache_only_rebuilds_on_change() {
        let mut cache = TrayMenuCache::new();
        let base = TrayMenuInputs {
            kind: nodes::TunnelKind::Connected,
            busy: false,
            mode: nodes::VpnMode::Wg,
            status_label: "Connected",
        };
        assert!(cache.needs_rebuild(base));
        // Repeated identical frames do not rebuild or re-lock the snapshot.
        assert!(!cache.needs_rebuild(base));
        assert!(!cache.needs_rebuild(base));

        for changed in [
            TrayMenuInputs { busy: true, ..base },
            TrayMenuInputs {
                kind: nodes::TunnelKind::Disconnected,
                ..base
            },
            TrayMenuInputs {
                mode: nodes::VpnMode::Mixnet,
                ..base
            },
            TrayMenuInputs {
                status_label: "Connecting",
                ..base
            },
        ] {
            assert!(cache.needs_rebuild(changed));
            assert!(!cache.needs_rebuild(changed));
        }
    }

    #[test]
    fn stale_tray_power_actions_are_ignored() {
        use crate::nodes::{PowerAction, TunnelKind};

        // Stale Connect while already connected is ignored.
        assert_eq!(
            gated_tray_power_action(TrayAction::Connect, TunnelKind::Connected, false),
            None
        );
        assert_eq!(
            gated_tray_power_action(TrayAction::Disconnect, TunnelKind::Disconnected, false),
            None
        );
        // Busy and disconnecting states reject both stale actions.
        assert_eq!(
            gated_tray_power_action(TrayAction::Connect, TunnelKind::Disconnected, true),
            None
        );
        assert_eq!(
            gated_tray_power_action(TrayAction::Disconnect, TunnelKind::Disconnecting, false),
            None
        );

        // Current actions pass through.
        assert_eq!(
            gated_tray_power_action(TrayAction::Connect, TunnelKind::Disconnected, false),
            Some(PowerAction::Connect)
        );
        assert_eq!(
            gated_tray_power_action(TrayAction::Connect, TunnelKind::Offline, false),
            Some(PowerAction::Connect)
        );
        assert_eq!(
            gated_tray_power_action(TrayAction::Disconnect, TunnelKind::Connected, false),
            Some(PowerAction::Disconnect)
        );
        assert_eq!(
            gated_tray_power_action(TrayAction::Disconnect, TunnelKind::Connecting, false),
            Some(PowerAction::Disconnect)
        );
    }

    #[test]
    fn quit_handshake_offline_and_inflight_connect_are_safe() {
        let offline = TunnelState::Offline { reconnect: true };
        let disconnected = TunnelState::Disconnected;

        // Offline is treated as active: Disconnect is sent rather than exiting.
        assert_eq!(
            quit_decision(Some(&offline), false, false, false, false),
            QuitDecision::SendDisconnect
        );
        // After sending, wait for Disconnected (bounded by the deadline).
        assert_eq!(
            quit_decision(Some(&offline), false, false, true, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&offline), false, false, true, true),
            QuitDecision::Finish
        );
        assert_eq!(
            quit_decision(Some(&disconnected), false, false, true, false),
            QuitDecision::Finish
        );

        // Only daemon-gone + already-Disconnected can skip Disconnect.
        assert_eq!(
            quit_decision(Some(&disconnected), true, false, false, false),
            QuitDecision::Finish
        );
        assert_eq!(
            quit_decision(None, true, false, false, false),
            QuitDecision::SendDisconnect
        );

        // An in-flight connect is waited for until the busy-connect deadline;
        // if it never settles the bounded deadline forces finish.
        assert_eq!(
            quit_decision(None, false, true, false, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&disconnected), false, true, false, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(None, false, true, false, true),
            QuitDecision::Finish
        );
        assert_eq!(
            quit_decision(Some(&offline), false, true, false, true),
            QuitDecision::Finish
        );
        // Once the command settles before the deadline, decide/send disconnect.
        assert_eq!(
            quit_decision(Some(&offline), false, false, false, false),
            QuitDecision::SendDisconnect
        );

        assert!(daemon_is_gone(None));
        assert!(daemon_is_gone(Some(&DaemonState::Down(
            "offline".to_owned()
        ))));
        assert!(daemon_is_gone(Some(&DaemonState::AuthDenied)));
        assert!(!daemon_is_gone(Some(&DaemonState::Ok(DaemonInfo {
            version: "2026.18.1".to_owned(),
            network: "mainnet".to_owned(),
            git_commit: "test".to_owned(),
        }))));
    }

    #[test]
    fn quit_busy_connect_is_bounded_and_forces_finish() {
        // The busy-connect deadline covers the full 10 s RPC timeout plus
        // margin; the disconnect-hang grace remains 2.5 s.
        assert!(quit_deadline_for(false) >= Duration::from_secs(10));
        assert!(quit_deadline_for(false) <= Duration::from_secs(15));
        assert_eq!(quit_deadline_for(true), Duration::from_millis(2500));

        // Wedged busy_connect: waits before the deadline, forced Finish after.
        assert_eq!(
            quit_decision(None, true, true, false, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&TunnelState::Disconnected), true, true, false, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(None, true, true, false, true),
            QuitDecision::Finish
        );
        assert_eq!(
            quit_decision(Some(&TunnelState::Disconnected), false, true, false, true),
            QuitDecision::Finish
        );
    }

    #[test]
    fn quit_in_flight_connect_finishing_before_deadline_disconnects_cleanly() {
        let offline = TunnelState::Offline { reconnect: true };
        let disconnected = TunnelState::Disconnected;

        // Busy connect observed before the deadline: wait.
        assert_eq!(
            quit_decision(Some(&offline), false, true, false, false),
            QuitDecision::Wait
        );
        // Connect settles in time: enter the disconnect phase.
        assert_eq!(
            quit_decision(Some(&offline), false, false, false, false),
            QuitDecision::SendDisconnect
        );
        // Wait for the daemon to report Disconnected during the grace period.
        assert_eq!(
            quit_decision(Some(&offline), false, false, true, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&disconnected), false, false, true, false),
            QuitDecision::Finish
        );
    }

    #[test]
    fn quit_disconnect_deadline_is_not_preempted_by_busy_phase() {
        let offline = TunnelState::Offline { reconnect: true };
        let disconnected = TunnelState::Disconnected;

        // Once Disconnect was sent, the disconnect grace deadline (2.5 s) is
        // used; an unexpired deadline keeps waiting even if busy remains set.
        assert_eq!(quit_deadline_for(true), QUIT_DISCONNECT_TIMEOUT);
        assert_eq!(
            quit_decision(Some(&offline), false, true, true, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&offline), false, false, true, false),
            QuitDecision::Wait
        );
        // A failed/hung disconnect handles its own timeout by finishing.
        assert_eq!(
            quit_decision(Some(&offline), false, true, true, true),
            QuitDecision::Finish
        );
        // Disconnected wins immediately without waiting for the deadline once
        // the in-flight flag clears; while busy the grace wait still applies.
        assert_eq!(
            quit_decision(Some(&disconnected), false, true, true, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(Some(&disconnected), false, false, true, false),
            QuitDecision::Finish
        );
    }

    #[test]
    fn maximized_restore_skips_size_settle_and_pending_is_one_shot() {
        let normal = WindowState {
            x: 100,
            y: 80,
            width: 1120,
            height: 740,
            maximized: false,
        };
        let maximized = WindowState {
            maximized: true,
            ..normal
        };

        // Maximized restore: never re-apply based on saved normal size or a
        // DPI difference, whether the saved flag or live IsZoomed says so.
        assert!(!should_reapply_restored_geometry(
            maximized,
            96,
            144,
            false,
            Some((1920, 1040))
        ));
        assert!(!should_reapply_restored_geometry(
            normal,
            96,
            144,
            true,
            Some((1920, 1040))
        ));
        // Normal restore: no work when DPI and physical client size match.
        assert!(!should_reapply_restored_geometry(
            normal,
            96,
            96,
            false,
            Some((1120, 740))
        ));
        // DPI-only correction or a genuine size mismatch still re-applies.
        assert!(should_reapply_restored_geometry(
            normal,
            96,
            144,
            false,
            Some((1120, 740))
        ));
        assert!(should_reapply_restored_geometry(
            normal,
            96,
            96,
            false,
            Some((1680, 1110))
        ));
        assert!(should_reapply_restored_geometry(
            normal, 96, 96, false, None
        ));

        // Through the settle path: a maximized pending restore does not call
        // apply and is cleared after the first settle frame.
        let mut state = ShellState::new(PersistedState::default());
        state.main_hwnd = Some(42);
        state.restore_rescale = Some(PendingRestoreRescale {
            geometry: maximized,
            applied_dpi: 96,
        });
        let mut applies = 0;
        state.settle_restore_rescale_with(
            |_| 144,
            |_| false,
            |_| Some((1920, 1040)),
            |_, _| applies += 1,
        );
        assert_eq!(applies, 0);
        assert!(state.restore_rescale.is_none());
        state.settle_restore_rescale_with(
            |_| 144,
            |_| false,
            |_| Some((1920, 1040)),
            |_, _| applies += 1,
        );
        assert_eq!(applies, 0);

        // Normal restore with a changed DPI applies exactly once across
        // repeated settle calls (one-shot pending state).
        state.restore_rescale = Some(PendingRestoreRescale {
            geometry: normal,
            applied_dpi: 96,
        });
        state.settle_restore_rescale_with(
            |_| 144,
            |_| false,
            |_| Some((1120, 740)),
            |_, geometry| {
                assert_eq!(geometry, normal);
                applies += 1;
            },
        );
        assert_eq!(applies, 1);
        assert!(state.restore_rescale.is_none());
        state.settle_restore_rescale_with(
            |_| 144,
            |_| false,
            |_| Some((1120, 740)),
            |_, _| applies += 1,
        );
        assert_eq!(applies, 1);
    }

    #[test]
    fn forced_finish_from_wedged_busy_connect_sends_disconnect_once() {
        let (mut app, mut commands, _events) =
            crate::app::tests::test_app(nym_vpn_lib_types::VpnServiceConfig::default());
        app.busy_connect = true;
        let mut disconnect_sent = false;
        let mut sends = 0;

        // Before the busy deadline the handshake waits; after it, Finish.
        assert_eq!(
            quit_decision(None, true, true, disconnect_sent, false),
            QuitDecision::Wait
        );
        assert_eq!(
            quit_decision(None, true, true, disconnect_sent, true),
            QuitDecision::Finish
        );

        // Finish sends one best-effort Disconnect even while busy_connect is
        // still set; the command is queued fire-and-forget.
        let busy = app.busy_connect;
        assert!(forced_finish_disconnect_once(
            &mut disconnect_sent,
            busy,
            || {
                app.disconnect_for_quit();
                sends += 1;
            }
        ));
        assert_eq!(sends, 1);
        assert!(disconnect_sent);
        let outgoing = commands.try_recv().expect("best-effort Disconnect queued");
        assert!(matches!(outgoing.command, Command::Disconnect));
        assert!(
            app.busy_connect,
            "fire-and-forget keeps busy state untouched"
        );
        assert!(commands.try_recv().is_err());

        // A repeated Finish/poll cannot send a second Disconnect.
        assert!(!forced_finish_disconnect_once(
            &mut disconnect_sent,
            busy,
            || {
                app.disconnect_for_quit();
                sends += 1;
            }
        ));
        assert_eq!(sends, 1);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn hide_before_first_paint_cancels_pending_show() {
        let mut gate = FirstPaintGate::default();
        assert_eq!(gate.request_native_show(false), None);
        gate.cancel_pending_show();
        assert_eq!(gate.mark_frame(1), None);
        assert_eq!(gate.mark_frame(2), None);
        // Requests after first paint still run immediately.
        assert_eq!(gate.request_native_show(true), Some(true));

        // The hide_window path cancels a pending native show before paint.
        let mut state = ShellState::new(PersistedState::default());
        assert_eq!(state.first_paint.request_native_show(false), None);
        let ctx = egui::Context::default();
        state.hide_window(&ctx);
        assert_eq!(state.first_paint.mark_frame(1), None);
    }

    #[test]
    fn native_show_is_deferred_until_first_paint() {
        let mut gate = FirstPaintGate::default();
        // A tray/second-instance show action before first paint is deferred.
        assert_eq!(gate.request_native_show(false), None);
        assert_eq!(gate.mark_frame(0), None);
        assert_eq!(gate.request_native_show(true), None);
        // Second update (frame_nr > 0) means the first frame painted; the
        // deferred native show runs once and then clears.
        assert_eq!(gate.mark_frame(1), Some(true));
        assert_eq!(gate.mark_frame(2), None);
        // Requests after first paint run natively immediately.
        assert_eq!(gate.request_native_show(false), Some(false));
        assert_eq!(gate.mark_frame(3), None);
    }

    #[test]
    fn phase_tracking_resets_when_tunnel_state_is_absent() {
        let mut last_phase = None;
        let disconnected = TunnelState::Disconnected;
        let offline = TunnelState::Offline { reconnect: true };
        let first = observe_tunnel_phase(&mut last_phase, Some(&disconnected), "").unwrap();
        assert_eq!(first.previous, None);
        assert_eq!(last_phase, Some(TunnelPhase::Disconnected));

        // Losing the tunnel state resets tracking, so the next state is a
        // silent fresh observation instead of a bogus transition balloon.
        assert_eq!(observe_tunnel_phase(&mut last_phase, None, ""), None);
        assert_eq!(last_phase, None);
        let after_reset = observe_tunnel_phase(&mut last_phase, Some(&offline), "").unwrap();
        assert_eq!(after_reset.previous, None);
        assert_eq!(after_reset.balloon, None);
        assert_eq!(last_phase, Some(TunnelPhase::Offline));

        // Normal transitions still produce balloons.
        let back = observe_tunnel_phase(&mut last_phase, Some(&disconnected), "").unwrap();
        assert_eq!(back.previous, Some(TunnelPhase::Offline));
        assert_eq!(
            back.balloon.map(|balloon| balloon.title),
            Some("NymLite disconnected".to_owned())
        );
    }

    #[test]
    fn tray_hint_delivery_only_persists_on_success() {
        let mut persisted = PersistedState::default();
        assert!(!record_tray_hint_delivery(&mut persisted, false));
        assert!(!persisted.tray_hint_shown);
        // Failed delivery leaves the hint eligible for the next close.
        assert!(
            close_window_decision(false, true, persisted.tray_hint_shown)
                .unwrap()
                .show_hint
        );

        assert!(record_tray_hint_delivery(&mut persisted, true));
        assert!(persisted.tray_hint_shown);
        assert!(
            !close_window_decision(false, true, persisted.tray_hint_shown)
                .unwrap()
                .show_hint
        );
    }

    #[test]
    fn launch_setting_state_is_visible_to_settings_screen() {
        let previous = LAUNCH_ON_STARTUP.swap(true, Ordering::SeqCst);
        assert!(launch_on_startup());
        LAUNCH_ON_STARTUP.store(false, Ordering::SeqCst);
        assert!(!launch_on_startup());
        LAUNCH_ON_STARTUP.store(previous, Ordering::SeqCst);
        assert_eq!(launch_on_startup(), previous);
    }
}
