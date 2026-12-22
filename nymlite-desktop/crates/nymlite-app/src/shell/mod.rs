//! Phase 5 Windows shell integration.
//!
//! This module owns process startup (`run`), the hidden tray/message window,
//! single-instance guard, window geometry persistence, autostart, file
//! logging, external links, tray balloons and the startup error screen.
//! `app.rs` only calls [`before_update`] / [`after_update`] / [`shutdown`] at
//! the marked Phase 5 hook points.

pub mod autostart;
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

use crate::app::{NymLiteApp, Screen};
use crate::nodes;
use crate::shell::notifications::{TunnelPhase, transition_balloon};
use crate::shell::single_instance::{Claim, SingleInstanceGuard};
use crate::shell::startup::{StartupErrorAction, StartupMachine, StartupState};
use crate::shell::tray::{TrayAction, TrayHandle};
use crate::shell::window_state::{
    MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH, PersistedState, WindowState, clamp_window_state,
    close_window_decision, default_window_state, load_persisted, save_persisted,
    validate_window_state,
};

const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(750);
const QUIT_DISCONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
const QUIT_POLL: Duration = Duration::from_millis(100);

static LAUNCH_ON_STARTUP: AtomicBool = AtomicBool::new(false);
static SHELL_STATE: Mutex<Option<ShellState>> = Mutex::new(None);

struct ShellState {
    persisted: PersistedState,
    startup: StartupMachine,
    main_hwnd: Option<isize>,
    tray: Option<TrayHandle>,
    allow_close: bool,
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
        Self {
            persisted,
            startup: StartupMachine::new(),
            main_hwnd: None,
            tray: None,
            allow_close: false,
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
        if std::env::var_os("NYMLITE_SIMULATE_STARTUP_FAILURE").is_some()
            && !self.simulated_failure_once
        {
            self.simulated_failure_once = true;
            return Err(
                "Simulated startup failure. Retry will continue with normal initialization."
                    .to_owned(),
            );
        }

        native::apply_dark_titlebar(hwnd);
        let tray_handle = TrayHandle::create(ctx)?;
        self.tray = Some(tray_handle);

        // Non-fatal: log and leave the toggle off if the Run key cannot be read.
        match autostart::is_launch_enabled() {
            Ok(enabled) => LAUNCH_ON_STARTUP.store(enabled, Ordering::SeqCst),
            Err(err) => {
                LAUNCH_ON_STARTUP.store(false, Ordering::SeqCst);
                logger::warn(&format!("could not read launch-with-windows value: {err}"));
            }
        }

        self.sync_tray(app, ctx);
        logger::info("Windows shell initialized (tray, single-instance window, logging)");
        Ok(())
    }

    fn show_window(&self, ctx: &egui::Context) {
        if let Some(hwnd) = self.main_hwnd {
            native::show_and_focus(hwnd);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        logger::info("main window shown");
    }

    fn hide_window(&self, ctx: &egui::Context) {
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
                    logger::info("tray action: connect");
                    app.connect();
                }
                TrayAction::Disconnect => {
                    logger::info("tray action: disconnect");
                    app.disconnect();
                }
                TrayAction::Quit => self.begin_quit(app, ctx),
            }
        }
    }

    fn begin_quit(&mut self, app: &mut NymLiteApp, ctx: &egui::Context) {
        if self.quitting || self.allow_close {
            return;
        }
        self.save_window(ctx);
        let active =
            TunnelPhase::from_tunnel(app.tunnel.as_ref()).is_some_and(TunnelPhase::is_active);
        if active {
            if !app.busy_connect {
                app.disconnect();
                self.quit_disconnect_sent = true;
            }
            self.quitting = true;
            self.quit_deadline = Some(Instant::now() + QUIT_DISCONNECT_TIMEOUT);
            logger::info("quit requested from tray; disconnecting tunnel");
            ctx.request_repaint_after(QUIT_POLL);
        } else {
            self.finish_quit(ctx, "quit requested from tray");
        }
    }

    fn poll_quit(&mut self, app: &mut NymLiteApp, ctx: &egui::Context) -> bool {
        if !self.quitting {
            return false;
        }
        let active =
            TunnelPhase::from_tunnel(app.tunnel.as_ref()).is_some_and(TunnelPhase::is_active);
        if active && !self.quit_disconnect_sent && !app.busy_connect {
            // A connect was in flight when Quit was chosen; disconnect as soon
            // as that command settles instead of exiting and leaving it up.
            self.quit_disconnect_sent = true;
            app.disconnect();
        }
        let expired = self
            .quit_deadline
            .is_some_and(|deadline| Instant::now() >= deadline);
        if !active || expired {
            self.finish_quit(ctx, "quit complete");
            return true;
        }
        ctx.request_repaint_after(QUIT_POLL);
        false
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
        let model = tray::menu_model(kind, app.busy_connect, app.mode(), &app.status);
        tray::set_menu_model(model);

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
        let Some(next) = TunnelPhase::from_tunnel(app.tunnel.as_ref()) else {
            return;
        };
        match self.last_phase {
            None => {
                self.last_phase = Some(next);
                logger::info(&format!("tunnel state: {next:?}"));
            }
            Some(previous) => {
                if previous != next {
                    logger::info(&format!("tunnel state: {previous:?} -> {next:?}"));
                    if let Some(balloon) =
                        transition_balloon(Some(previous), next, &app.status.detail)
                    {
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
                    self.last_phase = Some(next);
                }
            }
        }
    }
}

/// Reads the current window rect/size from egui's viewport info.
fn current_window_state(ctx: &egui::Context) -> Option<WindowState> {
    let viewport = ctx.input(|input| input.viewport().clone());
    if viewport.minimized == Some(true) {
        return None;
    }
    let outer = viewport.outer_rect?;
    let inner = viewport.inner_rect?;
    let candidate = WindowState {
        x: outer.min.x.round() as i32,
        y: outer.min.y.round() as i32,
        width: inner.width().round() as i32,
        height: inner.height().round() as i32,
        maximized: viewport.maximized.unwrap_or(false),
    };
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

    let persisted = load_persisted();
    window_state::ensure_dpi_awareness();
    let monitors = window_state::enumerate_monitors_logical();
    let restored = persisted
        .window
        .map(|state| clamp_window_state(state, &monitors));
    let geometry = restored.unwrap_or_else(|| default_window_state(&monitors));

    {
        let mut slot = match SHELL_STATE.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(ShellState::new(persisted));
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(single_instance::APP_TITLE)
        .with_inner_size([geometry.width as f32, geometry.height as f32])
        .with_min_inner_size([MIN_WIDTH as f32, MIN_HEIGHT as f32])
        .with_max_inner_size([MAX_WIDTH as f32, MAX_HEIGHT as f32])
        .with_visible(false)
        .with_icon(native::window_icon_data());
    if restored.is_some() {
        viewport = viewport
            .with_position([geometry.x as f32, geometry.y as f32])
            .with_maximized(geometry.maximized);
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: restored.is_none(),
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

    if state.startup.should_attempt() {
        let hwnd = native::hwnd_from_frame(frame);
        state.startup.start_attempt();
        let result = match hwnd {
            Some(hwnd) => {
                state.main_hwnd = Some(hwnd);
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

    if let Some((message, attempt)) = state.startup.error() {
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested || state.allow_close {
            state.allow_close = true;
            return true;
        }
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
        return true;
    }

    if !matches!(state.startup.state(), StartupState::Ready) {
        return true;
    }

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
                if policy.show_hint {
                    state.persisted.tray_hint_shown = true;
                }
                state.save_window(ctx);
                state.hide_window(ctx);
                if policy.show_hint {
                    let hint = notifications::tray_hint_balloon();
                    let delivered = state
                        .tray
                        .as_ref()
                        .is_some_and(|tray_handle| tray_handle.notify(&hint));
                    logger::info(&format!(
                        "first close-to-tray hint {}",
                        if delivered {
                            "shown"
                        } else {
                            "could not be shown"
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
    use crate::shell::window_state::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MonitorArea};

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

        let default = default_window_state(&monitors);
        assert_eq!(default.width, DEFAULT_WIDTH);
        assert_eq!(default.height, DEFAULT_HEIGHT);
        assert_eq!(default.x, (1920 - DEFAULT_WIDTH) / 2);
        assert_eq!(default.y, (1040 - DEFAULT_HEIGHT) / 2);
    }

    #[test]
    fn launch_setting_state_is_visible_to_settings_screen() {
        let _ = launch_on_startup();
    }
}
