//! Application state, screen router, top bar and bridge action handling.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    Vec2, pos2, vec2,
};
use nym_vpn_lib_types::{
    AccountControllerState, BridgeMode, BridgeTransport, CustomDnsSettings, DnsServer,
    EstablishConnectionState, ExitPoint, FrontingMode, Gateway, GatewayIndependence, GatewayType,
    GeoExclusionSettings, HttpRpcSettings, MixnetTrafficConfig, NetworkStatisticsConfig,
    ParsedAccountLinks, RecentGateways, Socks5Settings, Socks5Status, TunnelState, TunnelType,
    VpnAccountSummary, VpnServiceConfig,
};

use crate::bridge::{
    Bridge, BridgeEvent, Command, CommandOutput, DaemonState, ExitClass, RequestId, SecretMnemonic,
    sanitize_account_error_code,
};
use crate::flags::FlagAtlas;
use crate::icons::Icon;
use crate::map::{self, MapFit, MapView, World, map_height, view_for_bbox};
use crate::nodes::{self, Hop, VpnMode};
use crate::screens::onboarding::OnboardingState;
use crate::screens::settings::SettingsUiState;
use crate::status::{self, StatusInfo, Tone};
use crate::theme;
use crate::widgets::badges::{self, DotTone};
use crate::widgets::buttons::{self, ButtonStyle};
use crate::widgets::tooltips;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Connect,
    Locations,
    Settings,
}

/// First-run daemon acquisition state (see `shell::daemon_install`).
/// The worker thread owns download/verify/install; the UI only polls.
#[derive(Debug, Clone)]
pub enum DaemonInstallState {
    Idle,
    Busy(String),
    Ready(crate::shell::daemon_install::InstallerReady),
    Failed(String),
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Warn,
    Danger,
}

/// How long a notice toast stays up before it dismisses itself (all kinds).
pub const NOTICE_TTL_MS: i64 = 5_000;

/// How long a fetched gateway list is trusted before `ensure_gateways_*`
/// refetches it. The daemon refreshes its own cache every ~10 minutes and
/// gateways join/leave (and ASN classifications change) in between; without
/// a client-side refetch a long-running app keeps showing the launch-time
/// list (e.g. a newly-residential RU gateway missing until restart).
pub const GATEWAY_LIST_TTL_MS: i64 = 120_000;

#[derive(Debug, Clone)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
    pub expires_at_ms: i64,
}

/// True once `now_ms` reaches the notice expiry.
pub fn notice_expired(notice: &Notice, now_ms: i64) -> bool {
    now_ms >= notice.expires_at_ms
}

#[derive(Debug, Clone, Copy)]
pub struct Anim {
    pub from: MapView,
    pub to: MapView,
    pub start: f64,
    pub duration: f64,
}

pub struct Bench {
    pub duration: f64,
    pub start: f64,
    pub last_report: f64,
    pub pan_dir: f32,
    pub frames: Vec<f32>,
}

impl Bench {
    fn report(label: &str, frames: &[f32]) {
        if frames.is_empty() {
            return;
        }
        let mut sorted = frames.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let sum: f32 = frames.iter().sum();
        let avg = sum / frames.len() as f32;
        let p95 = sorted[((frames.len() - 1) as f32 * 0.95) as usize];
        let max = *sorted.last().unwrap();
        println!(
            "[bench] {label}: frames={} avg={avg:.2}ms p95={p95:.2}ms max={max:.2}ms fps={:.1}",
            frames.len(),
            1000.0 / avg.max(0.001)
        );
    }
}

/// Identifies the route markers currently drawn on the Connect map so the map
/// returns to automatic framing when the route changes.
pub type RouteKey = (Option<(f64, f64, bool)>, Option<(f64, f64, bool)>);

/// Single in-flight mode change: unlike per-request captured rollback values,
/// rollback prefers the last authoritative daemon config.
struct PendingMode {
    id: RequestId,
    desired: VpnMode,
    previous_two_hop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingField {
    AllowLan,
    DisableIpv6,
    EnableAdBlocking,
    EnableConflictDetection,
    BridgeMode,
    LockdownMode,
    AutoConnect,
    TwoHop,
    Netstack,
    CustomDnsEnabled,
    CustomDnsServers,
    MixnetTraffic,
    FrontingMode,
    TransportPreference,
    EnableGeoLocation,
    GatewayIndependence,
    GatewayIndependenceNotifications,
    NetworkStatsEnabled,
    NetworkStatsAllowDisconnected,
    SplitTunnelEnabled,
    SplitTunnelApps,
    GeoExclusionEnabled,
    GeoExclusionListenPort,
    GeoExclusionCountries,
    EnableQuad9,
}

#[derive(Debug, Clone)]
enum SettingValue {
    Bool(bool),
    BridgeMode(BridgeMode),
    FrontingMode(FrontingMode),
    TransportPreference(Option<BridgeTransport>),
    MixnetTraffic(MixnetTrafficConfig),
    DnsServers(Vec<DnsServer>),
    GatewayIndependence(GatewayIndependence),
    NetworkStats(NetworkStatisticsConfig),
    SplitApps(Vec<nym_vpn_lib_types::SplitApp>),
    ListenPort(u16),
    CountryList(Vec<String>),
}

/// One in-flight settings RPC with the value to restore if it fails.
struct PendingSetting {
    field: SettingField,
    previous: SettingValue,
    /// Authoritative config revision when the RPC was sent; a failure
    /// arriving after a newer config event must not roll back over it.
    config_revision: u64,
}

/// Kind of an ordered settings apply chain; drives which draft the Settings
/// screen clears/marks clean when the chain finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChainKind {
    CustomDns,
    Mixnet,
    GeoExclusion,
}

/// One step of an ordered settings apply chain.
struct ChainStep {
    field: SettingField,
    previous: SettingValue,
    command: Command,
}

/// An ordered chain of settings commands (custom DNS enable+servers, mixnet
/// tuning, geo exclusion port+countries), mirroring
/// the Locations apply chain: the next command is only sent after the previous
/// one succeeds, the first failure aborts the chain and rolls back the failed
/// step's optimistic value, and the in-screen draft is kept for retry. The
/// in-flight `Command` itself is consumed by the bridge, so only its label is
/// kept for error messages.
struct PendingChain {
    kind: ChainKind,
    current_id: RequestId,
    step_field: SettingField,
    step_previous: SettingValue,
    step_label: &'static str,
    remaining: VecDeque<ChainStep>,
    /// Authoritative config revision at chain start; rollback is skipped when
    /// `apply_config` bumped the revision (a newer daemon config arrived).
    config_revision: u64,
}

/// Phase 4 account/settings bookkeeping grouped into one `Default` struct to
/// keep `app.rs` initializers and bridge-reset plumbing compact.
#[derive(Default)]
pub struct AccountBookkeeping {
    pub account_id: Option<String>,
    pub account_summary: Option<VpnAccountSummary>,
    pub account_links: Option<ParsedAccountLinks>,
    pub account_refreshing: bool,
    pending_account_refresh: Option<RequestId>,
    pending_account_state: Option<RequestId>,
    pending_account_id: Option<RequestId>,
    pending_account_summary: Option<RequestId>,
    pending_account_links: Option<RequestId>,
    account_details_requested: bool,
    pub forget_busy: bool,
    pending_forget: Option<RequestId>,
    pending_settings: HashMap<RequestId, PendingSetting>,
    /// In-flight ordered settings chain (custom DNS / mixnet / geo
    /// exclusion); at most one runs at a time.
    pending_chain: Option<PendingChain>,
    /// Cached `is_split_tunnel_supported` (queried once per session).
    pub split_tunnel_supported: Option<bool>,
    split_tunnel_query_attempted: bool,
    /// Earliest retry time after a failed support query (backoff gate).
    split_tunnel_query_retry_after: Option<Instant>,
    pending_split_tunnel_query: Option<RequestId>,
    pub settings_ui: SettingsUiState,
    pub onboarding: OnboardingState,
}

impl AccountBookkeeping {
    /// Registers an in-flight setting. A second in-flight change to the
    /// same field supersedes the first: the new entry inherits the
    /// earliest `previous` so a rollback restores the original value,
    /// and the superseded entry's late result is ignored.
    fn insert_pending(
        &mut self,
        id: RequestId,
        field: SettingField,
        previous: SettingValue,
        config_revision: u64,
    ) {
        let previous = match self
            .pending_settings
            .iter()
            .find(|(_, pending)| pending.field == field)
            .map(|(existing_id, pending)| (*existing_id, pending.previous.clone()))
        {
            Some((existing_id, earliest)) => {
                self.pending_settings.remove(&existing_id);
                earliest
            }
            None => previous,
        };
        self.pending_settings.insert(
            id,
            PendingSetting {
                field,
                previous,
                config_revision,
            },
        );
    }

    /// Clears in-flight bookkeeping after a daemon session ends/goes down.
    /// Returns the in-flight chain step so the caller can roll its optimistic
    /// value back (committed steps stay applied until the authoritative
    /// config arrives; the screen draft is kept like the Locations draft).
    fn reset_pending(&mut self) -> Vec<(SettingField, SettingValue)> {
        // Every unconfirmed single setting must be rolled back by the
        // caller, not silently dropped (bridge-death path).
        let mut rollbacks: Vec<(SettingField, SettingValue)> = self
            .pending_settings
            .drain()
            .map(|(_, pending)| (pending.field, pending.previous))
            .collect();
        if let Some(chain) = self.pending_chain.take() {
            rollbacks.push((chain.step_field, chain.step_previous));
        }
        let aborted = rollbacks;
        self.pending_split_tunnel_query = None;
        self.split_tunnel_query_attempted = false;
        self.split_tunnel_query_retry_after = None;
        self.pending_account_refresh = None;
        self.pending_account_state = None;
        self.pending_account_id = None;
        self.pending_account_summary = None;
        self.pending_account_links = None;
        self.account_refreshing = false;
        self.forget_busy = false;
        self.pending_forget = None;
        self.account_details_requested = false;
        self.onboarding.busy = false;
        self.onboarding.pending = None;
        self.onboarding.error = None;
        self.settings_ui.confirm_forget = false;
        self.settings_ui.confirm_stats_reset = false;
        if self.account_links.is_none() {
            self.onboarding.links_requested = false;
        }
        aborted
    }
}

const REFRESH_WATCHDOG: Duration = Duration::from_secs(30);

/// In-flight top-bar Refresh: restores class flags, then selects a country
/// exit, reporting a single notice once both bridge commands finish.
struct PendingRefresh {
    class_id: RequestId,
    exit_id: RequestId,
    previous_exit: ExitPoint,
    previous_residential: bool,
    previous_datacenter: bool,
    code: String,
    name: String,
    class_done: bool,
    exit_done: bool,
    error: Option<String>,
    /// Tunnel was active at Refresh time: reconnect after the exit change.
    reconnect: bool,
    /// "Reset used servers on Refresh" was on at click time: clear the 24h
    /// exit history on success (before recording the new exit).
    reset_used: bool,
}

pub struct NymLiteApp {
    // Rendering / diagnostics
    pub world: World,
    pub mesh: egui::Mesh,
    pub flags: Option<FlagAtlas>,
    pub view: MapView,
    pub connect_view: Option<MapView>,
    pub connect_route_key: Option<RouteKey>,
    pub anim: Option<Anim>,
    pub hovered: Option<usize>,
    pub selected: Option<usize>,
    pub frame_ms: f32,
    pub updates: Arc<AtomicU64>,
    pub created: Instant,
    pub trace_updates: bool,
    pub animate_forever: bool,
    pub bench: Option<Bench>,
    pub diagnostics: bool,

    // Router
    pub screen: Screen,
    pub locations_hop: Hop,
    pub locations_ui: crate::screens::locations::LocationsUi,

    // Daemon bridge and live daemon state
    pub bridge: Option<Bridge>,
    pub trace: bool,
    pub daemon: Option<DaemonState>,
    pub tunnel: Option<TunnelState>,
    pub config: Option<Box<VpnServiceConfig>>,
    /// Phase 3 hook: bumped only on authoritative `BridgeEvent::Config`
    /// (`apply_config`); Locations uses it to guard rollbacks.
    config_revision: u64,
    pub account: Option<AccountControllerState>,
    pub status: StatusInfo,
    last_status: Option<StatusInfo>,
    pub tunnel_error: Option<String>,
    pub busy_connect: bool,
    /// Connecting-phase tracking for the Connect card progress line:
    /// when the current Connecting phase (and stage) began, Unix ms.
    pub connecting_since_ms: Option<i64>,
    pub connecting_stage: Option<EstablishConnectionState>,
    pub connecting_stage_since_ms: Option<i64>,
    connecting_retry_attempt: u32,
    /// Connect watchdog already restarted this attempt (once per manual connect).
    connect_watchdog_fired: bool,
    /// Watchdog-initiated disconnect in flight; reconnect once Disconnected.
    connect_auto_reconnect: bool,
    /// A user-initiated disconnect is in flight (distinguishes an intentional
    /// Disconnect from an unexpected drop).
    disconnect_requested: bool,
    /// Tunnel was Connected this session (unexpected-drop reconnect gate).
    was_connected: bool,
    /// Unexpected-drop auto-reconnect attempts issued since last Connected.
    drop_reconnect_attempts: u32,
    /// Next allowed unexpected-drop reconnect attempt (Unix ms).
    drop_reconnect_at_ms: Option<i64>,
    /// First-run daemon download/install flow state.
    pub daemon_install_state: DaemonInstallState,
    daemon_install_rx:
        Option<std::sync::mpsc::Receiver<crate::shell::daemon_install::DaemonInstallEvent>>,
    /// Last `sc query` service-presence check (throttled, for the setup UI).
    daemon_service_checked_at: Option<Instant>,
    daemon_service_present: Option<bool>,
    pub pending_connect: Option<RequestId>,
    pending_disconnect: Option<RequestId>,
    pending_reconnect: Option<RequestId>,
    pending_mode: Option<PendingMode>,
    /// Last `enable_two_hop` reported by the daemon (not optimistic UI state).
    authoritative_two_hop: Option<bool>,
    pub refresh_busy: bool,
    pending_refresh: Option<PendingRefresh>,
    /// Gateway type a Refresh click is waiting to load for the current mode.
    refresh_wait: Option<GatewayType>,
    refresh_watchdog: Option<Instant>,
    /// Lowercase exit country code -> last used Unix ms (24h rotation).
    exit_history: HashMap<String, i64>,
    /// Persist exit history to locations-prefs.ini (false in unit tests).
    exit_history_persist: bool,
    /// Persist `exit_class_pref` to locations-prefs.ini (false in unit tests).
    exit_class_persist: bool,
    /// "Reset used servers on Refresh": clear the 24h exit history each
    /// successful Refresh so a recently used exit can be picked again.
    pub reset_used_on_refresh: bool,
    /// Persist `reset_used_on_refresh` to locations-prefs.ini (false in tests).
    reset_used_persist: bool,

    // Gateways for the route map and node summaries
    pub exit_class_pref: ExitClass,
    pub gateways: HashMap<GatewayType, Vec<Gateway>>,
    pub gateways_loading: HashSet<GatewayType>,
    pub gateways_error: HashMap<GatewayType, String>,
    /// Last successful (or empty) list fetch per type, for `GATEWAY_LIST_TTL_MS`.
    gateways_fetched_at: HashMap<GatewayType, i64>,
    pending_gateways: HashMap<RequestId, GatewayType>,
    pub recent: Option<(TunnelType, RecentGateways)>,
    pending_recent: Option<(RequestId, TunnelType)>,
    /// Last SOCKS5 status reported by the daemon (Settings proxy card).
    pub socks5_status: Option<Socks5Status>,
    pending_socks5_status: Option<RequestId>,
    /// Backoff after a failed SOCKS5 status query (retried after 5s, like
    /// the split-tunnel support query) so Settings doesn't spin on RPCs.
    socks5_status_retry_after: Option<Instant>,
    pending_socks5_action: Option<RequestId>,
    /// Desired SOCKS5 toggle while its RPC is in flight (optimistic);
    /// cleared when the action result arrives / a fresh status does.
    pub socks5_desired: Option<bool>,
    pending_stats_seed_reset: Option<RequestId>,

    // Settings and account (Phase 4)
    pub account_ui: AccountBookkeeping,

    // Toasts
    pub notice: Option<Notice>,
}

/// Backoff before the next unexpected-drop reconnect attempt (1-based).
fn drop_reconnect_backoff_ms(attempt: u32) -> i64 {
    match attempt {
        0 | 1 => 2_000,
        2 => 5_000,
        3 => 10_000,
        4 => 20_000,
        _ => 30_000,
    }
}

impl NymLiteApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let world = World::load();
        let mesh = base_mesh(&world);
        println!(
            "[app] world: {} countries, {} vertices, {} triangles",
            world.countries.len(),
            world.vertex_count,
            world.triangle_count
        );
        let flags = Some(FlagAtlas::load(&cc.egui_ctx));

        let args: Vec<String> = std::env::args().collect();
        let updates = Arc::new(AtomicU64::new(0));
        let bench_seconds = args.iter().position(|arg| arg == "--bench").map(|i| {
            args.get(i + 1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(6.0)
        });
        if bench_seconds.is_some() {
            println!("[bench] starting");
        }

        let trace_updates = args.iter().any(|arg| arg == "--idle");
        if let Some(i) = args.iter().position(|arg| arg == "--idle") {
            let seconds = args
                .get(i + 1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(6.0);
            let updates = updates.clone();
            let ctx = cc.egui_ctx.clone();
            let spawned = Instant::now();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(seconds));
                let count = updates.load(Ordering::Relaxed);
                println!(
                    "[idle] updates={count} over {seconds:.1}s (after spawn {:.0}ms)",
                    spawned.elapsed().as_secs_f64() * 1000.0
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }

        let trace = args.iter().any(|arg| arg == "--trace")
            || std::env::var("NYMLITE_TRACE").is_ok_and(|v| !v.is_empty() && v != "0");
        let diagnostics = trace_updates || trace || bench_seconds.is_some();
        let bridge = Bridge::spawn(cc.egui_ctx.clone(), trace);
        let status = status::status_info(None, None, None);

        Self {
            world,
            mesh,
            flags,
            view: if bench_seconds.is_some() {
                MapView::full().zoom_at(2.8, 0.5, 0.5)
            } else {
                MapView::full()
            },
            connect_view: None,
            connect_route_key: None,
            anim: None,
            hovered: None,
            selected: None,
            frame_ms: 0.0,
            updates,
            created: Instant::now(),
            trace_updates,
            animate_forever: false,
            bench: bench_seconds.map(|duration| Bench {
                duration,
                start: 0.0,
                last_report: 0.0,
                pan_dir: 1.0,
                frames: Vec::with_capacity(1024),
            }),
            diagnostics,
            screen: Screen::Connect,
            locations_hop: Hop::Exit,
            locations_ui: Default::default(),
            bridge: Some(bridge),
            trace,
            daemon: None,
            tunnel: None,
            config: None,
            config_revision: 0, // Phase 3 hook
            account: None,
            status,
            last_status: None,
            tunnel_error: None,
            busy_connect: false,
            connecting_since_ms: None,
            connecting_stage: None,
            connecting_stage_since_ms: None,
            connecting_retry_attempt: 0,
            connect_watchdog_fired: false,
            connect_auto_reconnect: false,
            disconnect_requested: false,
            was_connected: false,
            drop_reconnect_attempts: 0,
            drop_reconnect_at_ms: None,
            daemon_install_state: DaemonInstallState::Idle,
            daemon_install_rx: None,
            daemon_service_checked_at: None,
            daemon_service_present: None,
            pending_connect: None,
            pending_disconnect: None,
            pending_reconnect: None,
            pending_mode: None,
            authoritative_two_hop: None,
            refresh_busy: false,
            pending_refresh: None,
            refresh_wait: None,
            refresh_watchdog: None,
            exit_history: crate::screens::locations::load_exit_history(),
            exit_history_persist: true,
            exit_class_persist: true,
            reset_used_on_refresh: crate::screens::locations::load_reset_used_on_refresh(),
            reset_used_persist: true,
            exit_class_pref: crate::screens::locations::load_exit_class_pref().unwrap_or_default(),
            gateways: HashMap::new(),
            gateways_loading: HashSet::new(),
            gateways_error: HashMap::new(),
            gateways_fetched_at: HashMap::new(),
            pending_gateways: HashMap::new(),
            recent: None,
            pending_recent: None,
            socks5_status: None,
            pending_socks5_status: None,
            socks5_status_retry_after: None,
            pending_socks5_action: None,
            socks5_desired: None,
            pending_stats_seed_reset: None,
            account_ui: AccountBookkeeping::default(),
            notice: None,
        }
    }

    // ── state helpers ───────────────────────────────────────────────────────

    pub fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    /// Unexpected-drop auto-reconnect: the tunnel was Connected this session
    /// and left Connected/Error/Offline without a user disconnect. The daemon
    /// blocks traffic in Connecting/Error states (kill switch), so retrying
    /// cannot leak. Capped backoff: 2s, 5s, 10s, 20s, 30s (max 5 attempts);
    /// a manual Disconnect (see `disconnect`) cancels the cycle.
    fn maybe_drop_reconnect(&mut self, now: i64) {
        // Defense in depth: an intentional disconnect must never be
        // resurrected here, whatever the caller/keying state.
        if self.disconnect_requested {
            return;
        }
        if !self.was_connected || self.busy_connect {
            return;
        }
        if self.drop_reconnect_at_ms.is_some_and(|at| now < at) {
            return;
        }
        if self.drop_reconnect_attempts >= 5 {
            self.was_connected = false;
            self.push_notice(
                NoticeKind::Danger,
                "Connection lost and auto-reconnect gave up. Traffic stays \
                 blocked while the tunnel is down if Lockdown is on; use \
                 Connect to retry.",
            );
            return;
        }
        self.drop_reconnect_attempts += 1;
        let attempt = self.drop_reconnect_attempts;
        self.drop_reconnect_at_ms = Some(now + drop_reconnect_backoff_ms(attempt));
        crate::shell::logger::info(&format!(
            "unexpected drop: auto-reconnect attempt {attempt}/5"
        ));
        self.push_notice(
            NoticeKind::Warn,
            format!("Connection lost — reconnecting… (attempt {attempt} of 5)"),
        );
        self.connect();
    }

    /// Maintains Connecting-phase start/stage timestamps from the current
    /// tunnel state. Idempotent per stage; clears outside Connecting.
    pub fn track_connecting(&mut self) {
        let now = Self::now_ms();
        // Extract owned facts first: the watchdog arms below call
        // `disconnect()`/`connect()` (&mut self) while tracking.
        #[derive(Clone, Copy)]
        enum Phase {
            Connecting {
                state: EstablishConnectionState,
                retry_attempt: u32,
            },
            Connected,
            Disconnected,
            Error,
            Other,
        }
        let phase = match self.tunnel.as_ref() {
            Some(TunnelState::Connecting {
                state,
                retry_attempt,
                ..
            }) => Phase::Connecting {
                state: *state,
                retry_attempt: *retry_attempt,
            },
            Some(TunnelState::Connected { .. }) => Phase::Connected,
            Some(TunnelState::Disconnected) => Phase::Disconnected,
            Some(TunnelState::Error(_)) => Phase::Error,
            _ => Phase::Other,
        };
        match phase {
            Phase::Connecting {
                state,
                retry_attempt,
            } => {
                let state = &state;
                let retry_attempt = &retry_attempt;
                // Connect watchdog: a first try stuck in the final stage
                // restarts once with a fresh gateway selection instead of
                // waiting out the daemon's longer retry timeout.
                if !self.connect_watchdog_fired
                    && !self.busy_connect
                    && nodes::connect_watchdog_should_fire(
                        *state,
                        *retry_attempt,
                        self.connecting_stage_since_ms
                            .map(|since| now - since)
                            .unwrap_or(0),
                        self.connect_watchdog_fired,
                        self.busy_connect,
                    )
                {
                    crate::shell::logger::info(
                        "connect watchdog: final stage exceeded 20s; restarting connection",
                    );
                    self.disconnect();
                    self.connect_watchdog_fired = true;
                    self.connect_auto_reconnect = true;
                }
                if self.connecting_since_ms.is_none() {
                    self.connecting_since_ms = Some(now);
                    self.connecting_stage = Some(*state);
                    self.connecting_stage_since_ms = Some(now);
                    self.connecting_retry_attempt = *retry_attempt;
                    crate::shell::logger::info(&format!(
                        "connecting stage: {} (try #{}, +0ms)",
                        nodes::progress_label(*state),
                        (*retry_attempt).max(1)
                    ));
                } else if self.connecting_stage != Some(*state)
                    || self.connecting_retry_attempt != *retry_attempt
                {
                    let stage_ms = self
                        .connecting_stage_since_ms
                        .map(|since| (now - since).max(0))
                        .unwrap_or(0);
                    self.connecting_stage = Some(*state);
                    self.connecting_stage_since_ms = Some(now);
                    self.connecting_retry_attempt = *retry_attempt;
                    crate::shell::logger::info(&format!(
                        "connecting stage: {} (try #{}, previous stage {}ms)",
                        nodes::progress_label(*state),
                        (*retry_attempt).max(1),
                        stage_ms
                    ));
                }
            }
            Phase::Connected => {
                self.connecting_since_ms = None;
                self.connecting_stage = None;
                self.connecting_stage_since_ms = None;
                self.connecting_retry_attempt = 0;
                self.connect_watchdog_fired = false;
                self.connect_auto_reconnect = false;
                // While a user disconnect is in flight the daemon may
                // still report Connected for a few frames — including
                // after the Disconnect RPC result has already been
                // processed. Clearing `disconnect_requested` (and
                // re-arming `was_connected`) here would make the
                // eventual Disconnected look like an unexpected drop
                // and auto-reconnect. The flag is consumed by the
                // Disconnected/Error branches (or cleared by connect()
                // / a failed-disconnect result), never here.
                if !self.disconnect_requested {
                    self.was_connected = true;
                }
                self.drop_reconnect_attempts = 0;
                self.drop_reconnect_at_ms = None;
            }
            Phase::Disconnected => {
                self.connecting_since_ms = None;
                self.connecting_stage = None;
                self.connecting_stage_since_ms = None;
                self.connecting_retry_attempt = 0;
                if self.connect_auto_reconnect && !self.busy_connect {
                    self.connect_auto_reconnect = false;
                    self.disconnect_requested = false;
                    crate::shell::logger::info("connect watchdog: reconnecting after restart");
                    self.connect();
                } else if self.disconnect_requested {
                    // Intentional disconnect: no auto-reconnect.
                    self.disconnect_requested = false;
                    self.was_connected = false;
                    self.drop_reconnect_attempts = 0;
                    self.drop_reconnect_at_ms = None;
                } else {
                    self.maybe_drop_reconnect(now);
                }
            }
            Phase::Error | Phase::Other => {
                self.connecting_since_ms = None;
                self.connecting_stage = None;
                self.connecting_stage_since_ms = None;
                self.connecting_retry_attempt = 0;
                if matches!(phase, Phase::Error) {
                    self.connect_watchdog_fired = false;
                    self.connect_auto_reconnect = false;
                }
                if self.disconnect_requested {
                    self.disconnect_requested = false;
                    self.was_connected = false;
                    self.drop_reconnect_attempts = 0;
                    self.drop_reconnect_at_ms = None;
                } else {
                    self.maybe_drop_reconnect(now);
                }
            }
        }
    }

    pub fn mode(&self) -> VpnMode {
        self.config
            .as_ref()
            .map(|config| VpnMode::from_config(config))
            .unwrap_or(VpnMode::Wg)
    }

    pub fn gateways_for(&self, gw_type: GatewayType) -> &[Gateway] {
        self.gateways
            .get(&gw_type)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn recent_for(&self, tunnel_type: TunnelType) -> Option<&RecentGateways> {
        self.recent
            .as_ref()
            .filter(|(ty, _)| *ty == tunnel_type)
            .map(|(_, recent)| recent)
    }

    pub fn push_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        let text = text.into();
        crate::shell::logger::info(&format!("notice [{kind:?}]: {text}"));
        self.notice = Some(Notice {
            kind,
            text: text.into(),
            expires_at_ms: Self::now_ms() + NOTICE_TTL_MS,
        });
    }

    /// Drains background daemon-install worker events into UI state.
    pub fn poll_daemon_install(&mut self) {
        let Some(rx) = self.daemon_install_rx.as_ref() else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(crate::shell::daemon_install::DaemonInstallEvent::Progress(msg)) => {
                    self.daemon_install_state = DaemonInstallState::Busy(msg);
                }
                Ok(crate::shell::daemon_install::DaemonInstallEvent::Ready(ready)) => {
                    crate::shell::logger::info(&format!(
                        "daemon installer ready: {} sha256={} signer={}",
                        ready.name, ready.sha256, ready.signer
                    ));
                    self.daemon_install_state = DaemonInstallState::Ready(ready);
                    self.daemon_install_rx = None;
                    break;
                }
                Ok(crate::shell::daemon_install::DaemonInstallEvent::Installed {
                    service_present,
                }) => {
                    self.daemon_install_rx = None;
                    self.daemon_service_checked_at = None;
                    if service_present {
                        self.daemon_install_state = DaemonInstallState::Installed;
                        self.push_notice(
                            NoticeKind::Info,
                            "Nym daemon installed. NymLite is connecting to the service…",
                        );
                    } else {
                        self.daemon_install_state = DaemonInstallState::Failed(
                            "The installer finished but the nym-vpnd service was not found afterwards. Try opening the official installer from the download page link."
                                .to_owned(),
                        );
                    }
                    break;
                }
                Ok(crate::shell::daemon_install::DaemonInstallEvent::Failed(msg)) => {
                    self.daemon_install_state = DaemonInstallState::Failed(msg);
                    self.daemon_install_rx = None;
                    break;
                }
                Err(_) => break,
            }
        }
    }

    /// Starts daemon acquisition: prepares the bundled official
    /// installer (verified locally, no network) when this build carries
    /// one; otherwise downloads+verifies the latest official installer.
    /// No-op while a step is already running or a verified installer is
    /// waiting for the user's install click.
    pub fn request_daemon_download(&mut self) {
        match &self.daemon_install_state {
            DaemonInstallState::Busy(_) | DaemonInstallState::Ready(_) => return,
            _ => {}
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.daemon_install_rx = Some(rx);
        if crate::shell::daemon_install::bundled_setup_available() {
            // One click: verify the bundled payload, then install
            // daemon-only in the same flow (UAC is the confirmation).
            self.daemon_install_state = DaemonInstallState::Busy(
                "Verifying bundled daemon and installing — approve the Windows prompt…".to_owned(),
            );
            crate::shell::logger::info("bundled daemon one-click install requested");
            std::thread::spawn(move || {
                crate::shell::daemon_install::install_bundled_direct(tx);
            });
            return;
        }
        let arch = std::env::var("PROCESSOR_ARCHITECTURE").unwrap_or_default();
        let suffix = crate::shell::daemon_install::installer_suffix_for_arch(&arch)
            .unwrap_or("x64")
            .to_owned();
        self.daemon_install_state =
            DaemonInstallState::Busy("Contacting Nymtech releases…".to_owned());
        crate::shell::logger::info("daemon download requested (latest official installer)");
        std::thread::spawn(move || {
            crate::shell::daemon_install::download_and_verify(tx, suffix);
        });
    }

    /// Runs the verified installer elevated. Only valid from Ready state.
    pub fn request_daemon_install_run(&mut self) {
        let DaemonInstallState::Ready(ready) = &self.daemon_install_state else {
            return;
        };
        let path = ready.path.clone();
        // Prefer a daemon-only install (extract payload, register the
        // service) when 7-Zip is available; fall back to the full
        // official installer otherwise.
        let seven_zip = if ready.daemon_only_possible {
            ready.seven_zip.clone()
        } else {
            None
        };
        let payload_dir = ready.payload_dir.clone();
        let daemon_only = payload_dir.is_some() || seven_zip.is_some();
        let (tx, rx) = std::sync::mpsc::channel();
        self.daemon_install_rx = Some(rx);
        match daemon_only {
            true => {
                self.daemon_install_state = DaemonInstallState::Busy(
                    "Installing the daemon only (no GUI app) — approve the Windows prompt…"
                        .to_owned(),
                );
                crate::shell::logger::info(&format!(
                    "daemon-only install requested: {}",
                    path.display()
                ));
                std::thread::spawn(move || {
                    crate::shell::daemon_install::install_daemon_only(
                        tx,
                        path,
                        seven_zip,
                        payload_dir,
                    );
                });
            }
            false => {
                self.daemon_install_state = DaemonInstallState::Busy(
                    "Running the official installer — approve the Windows prompt…".to_owned(),
                );
                crate::shell::logger::info(&format!(
                    "daemon install requested: {}",
                    path.display()
                ));
                std::thread::spawn(move || {
                    crate::shell::daemon_install::install_verified(tx, path);
                });
            }
        }
    }

    /// Whether a *healthy* daemon is installed (cached, re-checked at
    /// most every 5s): service registered AND its binary on disk. A
    /// stale registration with a missing binary counts as not present,
    /// so the setup/repair card shows instead of a dead "offline" pill.
    pub fn daemon_service_present_cached(&mut self) -> Option<bool> {
        let fresh = self
            .daemon_service_checked_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5));
        if !fresh {
            self.daemon_service_present =
                Some(crate::shell::daemon_install::daemon_service_healthy());
            self.daemon_service_checked_at = Some(Instant::now());
        }
        self.daemon_service_present
    }

    pub fn open_locations(&mut self, hop: Hop) {
        // Phase 3 hook: keep the hop stable while a location apply is in flight.
        if self.locations_ui.pending_apply.is_none() {
            self.locations_hop = hop;
        }
        self.screen = Screen::Locations;
    }

    // ── bridge plumbing ─────────────────────────────────────────────────────

    /// Applies everything the bridge thread has delivered since the last
    /// frame; each daemon event queued one repaint, so nothing is polled.
    pub(crate) fn pump_bridge(&mut self) {
        // Phase 3 hook (tests drive events)
        let (events, disconnected) = self
            .bridge
            .as_ref()
            .map(Bridge::drain_events)
            .unwrap_or_else(|| (Vec::new(), true));

        for event in events {
            match event {
                BridgeEvent::Daemon(state) => {
                    if self.trace {
                        println!("[ui] daemon state: {state:?}");
                    }
                    match &state {
                        DaemonState::Down(_) | DaemonState::AuthDenied => {
                            crate::shell::logger::warn(&format!("daemon: {state:?}"));
                        }
                        _ => crate::shell::logger::info(&format!("daemon: {state:?}")),
                    }
                    self.daemon = Some(state);
                    // A new session (or a down/reconnect event) invalidates
                    // pending command bookkeeping from the previous session.
                    self.reset_bridge_pending();
                }
                BridgeEvent::Config(config) => {
                    if self.trace {
                        println!(
                            "[ui] config: entry={:?} exit={:?} enable_two_hop={} residential_exit={} datacenter_exit={}",
                            config.entry_point,
                            config.exit_point,
                            config.enable_two_hop,
                            config.residential_exit,
                            config.datacenter_exit
                        );
                    }
                    // Always-on config log: this is the authoritative record
                    // of entry/exit selection (country vs pinned gateway)
                    // and the security-relevant flags as the daemon reports
                    // them, so pin/config mysteries can be traced after the
                    // fact.
                    crate::shell::logger::info(&format!(
                        "config: entry={:?} exit={:?} two_hop={} residential_exit={} datacenter_exit={} lockdown={} auto_connect={}",
                        config.entry_point,
                        config.exit_point,
                        config.enable_two_hop,
                        config.residential_exit,
                        config.datacenter_exit,
                        config.lockdown_mode,
                        config.auto_connect
                    ));
                    self.apply_config(config);
                }
                BridgeEvent::TunnelState(state) => {
                    if self.trace {
                        println!("[ui] tunnel state: {state}");
                    }
                    crate::shell::logger::info(&format!("tunnel: {state}"));
                    if matches!(state, TunnelState::Connected { .. }) {
                        let live = nodes::live_gateways(Some(&state));
                        crate::shell::logger::info(&format!(
                            "tunnel connected gateways: entry={:?} exit={:?}",
                            live.entry
                                .as_ref()
                                .map(|i| (i.id.as_str(), i.country_code.as_deref())),
                            live.exit
                                .as_ref()
                                .map(|i| (i.id.as_str(), i.country_code.as_deref()))
                        ));
                    }
                    let connected_exit = if matches!(state, TunnelState::Connected { .. })
                        && self.config.is_some()
                    {
                        nodes::live_gateways(Some(&state))
                            .exit
                            .and_then(|info| info.country_code.clone())
                    } else {
                        None
                    };
                    self.tunnel = Some(state);
                    self.track_connecting();
                    self.tunnel_error = None;
                    if let Some(code) = connected_exit {
                        self.record_exit(&code);
                    }
                }
                BridgeEvent::AccountState(state) => {
                    if self.trace {
                        println!("[ui] account state: {state:?}");
                    }
                    let changed = self.account.as_ref() != Some(&state);
                    if changed {
                        crate::shell::logger::info(&format!("account: {state:?}"));
                        if matches!(state, AccountControllerState::LoggedOut) {
                            self.account_ui.account_id = None;
                            self.account_ui.account_summary = None;
                            self.account_ui.onboarding.error = None;
                        }
                        self.account_ui.account_details_requested = false;
                    }
                    self.account = Some(state);
                }
                BridgeEvent::CommandResult {
                    id,
                    command,
                    result,
                } => {
                    // Sanitize Add account errors before the trace print and
                    // before any handler sees them: raw daemon/transport error
                    // text must never be printed or echoed by the UI.
                    let result = if command == "Add account" {
                        result.map_err(|err| sanitize_account_error_code(&err).to_owned())
                    } else {
                        result
                    };
                    if self.trace {
                        match &result {
                            Ok(_) => println!("[ui] command #{id} {command} ok"),
                            Err(err) => println!("[ui] command #{id} {command} error: {err}"),
                        }
                    }
                    // Always-on command audit line (account errors are the
                    // sanitized codes from above; never raw daemon payloads).
                    match &result {
                        Ok(_) => {
                            crate::shell::logger::info(&format!("command #{id} {command}: ok"))
                        }
                        Err(err) => crate::shell::logger::warn(&format!(
                            "command #{id} {command}: error {err}"
                        )),
                    }
                    self.handle_command_result(id, command, result);
                }
            }
        }

        if disconnected {
            if self.trace {
                println!("[ui] bridge event channel closed");
            }
            if !matches!(self.daemon, Some(DaemonState::Down(_))) {
                self.daemon = Some(DaemonState::Down(
                    "The VPN service bridge stopped.".to_owned(),
                ));
            }
            // Always reconcile pending bookkeeping, even if a Down event was
            // already processed earlier.
            self.reset_bridge_pending();
        }
    }

    /// Clears command/refresh bookkeeping that belongs to a daemon session.
    fn reset_bridge_pending(&mut self) {
        self.busy_connect = false;
        self.pending_connect = None;
        self.pending_disconnect = None;
        self.pending_reconnect = None;
        if let Some(pending) = self.pending_mode.take() {
            // Restore the last daemon-authoritative two-hop value so the
            // unconfirmed optimistic mode does not linger after bridge death.
            let restored = self
                .authoritative_two_hop
                .unwrap_or(pending.previous_two_hop);
            if let Some(config) = self.config.as_mut() {
                config.enable_two_hop = restored;
            }
        }
        self.cancel_refresh_state();
        self.pending_gateways.clear();
        self.gateways_loading.clear();
        self.pending_recent = None;
        self.pending_socks5_status = None;
        self.socks5_status = None;
        self.socks5_status_retry_after = None;
        self.pending_socks5_action = None;
        self.socks5_desired = None;
        self.pending_stats_seed_reset = None;
        crate::screens::locations::reset_pending(self); // Phase 3 hook
        for (field, previous) in self.account_ui.reset_pending() {
            self.rollback_setting(field, previous);
        }
    }

    fn cancel_refresh_state(&mut self) {
        self.refresh_wait = None;
        self.refresh_watchdog = None;
        self.refresh_busy = false;
        if let Some(pending) = self.pending_refresh.take()
            && let Some(config) = self.config.as_mut()
        {
            config.exit_point = pending.previous_exit;
            config.residential_exit = pending.previous_residential;
            config.datacenter_exit = pending.previous_datacenter;
        }
    }

    fn expire_stale_refresh(&mut self) {
        if self.refresh_busy
            && self
                .refresh_watchdog
                .is_some_and(|started| started.elapsed() > REFRESH_WATCHDOG)
        {
            self.cancel_refresh_state();
            self.push_notice(NoticeKind::Danger, "Exit refresh timed out. Try again.");
        }
    }

    /// Kind of the in-flight ordered settings chain, if any (used by the
    /// Settings screen to disable the matching Apply button).
    pub fn pending_chain_kind(&self) -> Option<ChainKind> {
        self.account_ui
            .pending_chain
            .as_ref()
            .map(|chain| chain.kind)
    }

    pub(crate) fn config_revision(&self) -> u64 {
        // Phase 3 hook
        self.config_revision
    }

    pub(crate) fn mark_bridge_down(&mut self, reason: &str) {
        self.daemon = Some(DaemonState::Down(reason.to_owned()));
        self.reset_bridge_pending();
    }

    fn apply_config(&mut self, config: Box<VpnServiceConfig>) {
        // Phase 3 hook: authoritative config events (including equal values)
        // advance the revision used by Locations rollback guards.
        self.config_revision = self.config_revision.wrapping_add(1);
        let mode = VpnMode::from_config(&config);
        self.authoritative_two_hop = Some(config.enable_two_hop);
        // Only adopt the daemon's class flags when both the previous and the
        // incoming config govern class selection (automatic/country/region).
        // Explicit/pinned/random exits keep the user's saved preference, and
        // an explicit -> filtered transition must not clobber it with
        // intermediate transient class flags.
        let class_governs = nodes::exit_uses_class_filter(&config.exit_point);
        let previous_governed = self
            .config
            .as_ref()
            .is_none_or(|prev| nodes::exit_uses_class_filter(&prev.exit_point));
        let class_change_pending = self.locations_ui.pending_class.is_some();
        if class_governs && previous_governed && !class_change_pending {
            let adopted = nodes::exit_class_from_config(&config);
            if adopted != self.exit_class_pref {
                crate::shell::logger::info(&format!(
                    "exit class pref adopted from daemon: {:?} -> {adopted:?}",
                    self.exit_class_pref
                ));
            }
            self.exit_class_pref = adopted;
        }
        // A daemon config event must not silently kill a Refresh that is
        // only waiting for the gateway list: same-mode events keep the
        // wait (and its watchdog) alive. Only a mode/exit-type change
        // cancels it, with a notice instead of silent disappearance.
        let new_exit_type = mode.gateway_type(Hop::Exit);
        if self.refresh_wait.is_some_and(|wait| wait != new_exit_type) {
            self.refresh_wait = None;
            self.refresh_busy = false;
            self.refresh_watchdog = None;
            self.push_notice(
                NoticeKind::Warn,
                "Refresh cancelled — connection mode changed.",
            );
        }
        self.config = Some(config);
        self.ensure_gateways_for_mode(mode);
        self.ensure_recent(mode);
    }

    pub(crate) fn ensure_gateways_for_mode(&mut self, mode: VpnMode) {
        for gw_type in mode.gateway_types() {
            if self.gateways_loading.contains(&gw_type) {
                continue;
            }
            // Refetch when the cached list is older than the TTL so a
            // long-running app picks up gateways that joined (or changed
            // ASN class) since launch. The old list keeps rendering until
            // the reply lands.
            let fresh = self.gateways.contains_key(&gw_type)
                && self
                    .gateways_fetched_at
                    .get(&gw_type)
                    .is_some_and(|at| Self::now_ms() - *at < GATEWAY_LIST_TTL_MS);
            if fresh {
                continue;
            }
            self.gateways_loading.insert(gw_type);
            let id = self
                .bridge
                .as_ref()
                .and_then(|bridge| bridge.send(Command::ListGateways(gw_type)));
            match id {
                Some(id) => {
                    self.pending_gateways.insert(id, gw_type);
                    self.gateways_error.remove(&gw_type);
                }
                None => {
                    self.gateways_loading.remove(&gw_type);
                    self.gateways_error
                        .insert(gw_type, "Bridge unavailable".to_owned());
                }
            }
        }
    }

    fn ensure_recent(&mut self, mode: VpnMode) {
        let tunnel_type = mode.tunnel_type();
        if self
            .recent
            .as_ref()
            .is_some_and(|(ty, _)| *ty == tunnel_type)
        {
            return;
        }
        if self
            .pending_recent
            .as_ref()
            .is_some_and(|(_, ty)| *ty == tunnel_type)
        {
            return;
        }
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::GetRecentGateways(tunnel_type)));
        if let Some(id) = id {
            self.pending_recent = Some((id, tunnel_type));
        }
    }

    fn handle_command_result(
        &mut self,
        id: RequestId,
        command: &'static str,
        result: Result<CommandOutput, String>,
    ) {
        if crate::screens::locations::handle_command_result(self, id, command, &result) {
            return;
        }
        // Route every Add account result through the onboarding error path even
        // if a Daemon(Down) event cleared `onboarding.pending` first. Raw error
        // text is never displayed or pushed as a generic toast.
        if command == "Add account" {
            let current = self.account_ui.onboarding.pending == Some(id);
            if current {
                self.account_ui.onboarding.pending = None;
                self.account_ui.onboarding.busy = false;
            }
            match result {
                Ok(_) => {
                    self.account_ui.onboarding.error = None;
                    self.request_account_details();
                }
                Err(err) => {
                    self.account_ui.onboarding.error = Some(friendly_account_error(&err));
                }
            }
            return;
        }
        if self.pending_connect == Some(id) {
            self.pending_connect = None;
            self.busy_connect = false;
            if let Err(err) = result {
                self.tunnel_error = Some(friendly_error(command, &err));
            }
            return;
        }
        if self.pending_reconnect == Some(id) {
            self.pending_reconnect = None;
            self.busy_connect = false;
            if let Err(err) = result {
                let text = friendly_error(command, &err);
                self.push_notice(NoticeKind::Danger, text);
            }
            return;
        }
        // Ordered settings chain (custom DNS / split tunnel apps / geo
        // exclusion): a success sends the next step, a failure aborts the
        // chain, rolls back the failed step's optimistic value (unless a
        // newer authoritative config event arrived) and keeps the screen
        // draft, like the Locations apply chain.
        if self
            .account_ui
            .pending_chain
            .as_ref()
            .is_some_and(|chain| chain.current_id == id)
        {
            self.handle_chain_result(id, result);
            return;
        }
        if self.account_ui.pending_split_tunnel_query == Some(id) {
            self.account_ui.pending_split_tunnel_query = None;
            if let Ok(CommandOutput::Bool(supported)) = result {
                self.account_ui.split_tunnel_supported = Some(supported);
                self.account_ui.split_tunnel_query_retry_after = None;
            } else {
                // Transient failure must not hide the card for the whole
                // session: allow a retry after a short backoff instead of
                // re-querying every frame.
                self.account_ui.split_tunnel_query_attempted = false;
                self.account_ui.split_tunnel_query_retry_after =
                    Some(Instant::now() + Duration::from_secs(5));
            }
            return;
        }
        if self.pending_disconnect == Some(id) {
            self.pending_disconnect = None;
            self.busy_connect = false;
            if let Err(err) = result {
                let text = friendly_error(command, &err);
                self.push_notice(NoticeKind::Danger, text);
                // The tunnel is still up: drop the intentional-
                // disconnect intent and restore drop detection so a
                // later genuine drop still auto-reconnects.
                if self.disconnect_requested {
                    self.disconnect_requested = false;
                    self.was_connected = true;
                }
            }
            return;
        }
        if self
            .pending_mode
            .as_ref()
            .is_some_and(|pending| pending.id == id)
        {
            let pending = self.pending_mode.take().expect("pending mode exists");
            match result {
                Ok(_) => {
                    if let Some(config) = self.config.as_mut() {
                        config.enable_two_hop = pending.desired == VpnMode::Wg;
                    }
                }
                Err(err) => {
                    // Prefer the last daemon-authoritative config over a stale
                    // per-request captured value.
                    let restored = self
                        .authoritative_two_hop
                        .unwrap_or(pending.previous_two_hop);
                    if let Some(config) = self.config.as_mut() {
                        config.enable_two_hop = restored;
                    }
                    let restored_mode = if restored {
                        VpnMode::Wg
                    } else {
                        VpnMode::Mixnet
                    };
                    self.ensure_gateways_for_mode(restored_mode);
                    self.ensure_recent(restored_mode);
                    let text = friendly_error(command, &err);
                    self.push_notice(NoticeKind::Danger, text);
                }
            }
            return;
        }
        if let Some(pending) = self.account_ui.pending_settings.remove(&id) {
            if let Err(err) = result {
                // A newer authoritative config arrived mid-RPC: trust it
                // over the stale captured previous value.
                if pending.config_revision == self.config_revision {
                    self.rollback_setting(pending.field, pending.previous);
                }
                let text = friendly_error(command, &err);
                self.push_notice(NoticeKind::Danger, text);
            }
            return;
        }
        if let Some(pending) = self.pending_refresh.as_mut() {
            let is_class = pending.class_id == id;
            let is_exit = pending.exit_id == id;
            if is_class || is_exit {
                if is_class {
                    pending.class_done = true;
                } else {
                    pending.exit_done = true;
                }
                if let Err(err) = &result
                    && pending.error.is_none()
                {
                    pending.error = Some(friendly_error(command, err));
                }
                let finished = pending.class_done && pending.exit_done;
                if finished {
                    let pending = self
                        .pending_refresh
                        .take()
                        .expect("pending refresh exists while finishing");
                    self.refresh_busy = false;
                    self.refresh_watchdog = None;
                    if let Some(error) = pending.error {
                        if let Some(config) = self.config.as_mut() {
                            config.exit_point = pending.previous_exit;
                            config.residential_exit = pending.previous_residential;
                            config.datacenter_exit = pending.previous_datacenter;
                        }
                        self.push_notice(NoticeKind::Danger, error);
                    } else {
                        // Refresh is an exit selection without a region mark,
                        // so it clears any client-side region origin like
                        // legacy `selectNode`.
                        self.locations_ui.client_regions.remove(&Hop::Exit);
                        if pending.reset_used {
                            self.exit_history.clear();
                        }
                        self.record_exit(&pending.code);
                        let text = if pending.reconnect {
                            format!(
                                "Exit changed to {}. It won't be picked again for 24h.",
                                pending.name
                            )
                        } else {
                            format!("Exit changed to {} for your next connection.", pending.name)
                        };
                        self.push_notice(NoticeKind::Info, text);
                        // Refresh must take effect on a live tunnel now, not
                        // on the next manual connect.
                        if pending.reconnect && self.tunnel_active() {
                            self.request_reconnect();
                        }
                    }
                }
                return;
            }
        }
        if let Some(gw_type) = self.pending_gateways.remove(&id) {
            self.gateways_loading.remove(&gw_type);
            let mut loaded = false;
            let mut failed = false;
            match result {
                Ok(CommandOutput::Gateways { gateways, .. }) if !gateways.is_empty() => {
                    self.gateways_error.remove(&gw_type);
                    self.gateways.insert(gw_type, gateways);
                    self.gateways_fetched_at.insert(gw_type, Self::now_ms());
                    loaded = true;
                }
                Ok(_) => {
                    // Stamp even an empty reply so per-frame ensure calls do
                    // not hammer the daemon while it has no list yet.
                    self.gateways_fetched_at.insert(gw_type, Self::now_ms());
                    self.gateways_error.insert(
                        gw_type,
                        "Exit locations are not available yet. Try again in a moment.".to_owned(),
                    );
                }
                Err(err) => {
                    failed = true;
                    self.gateways_error
                        .insert(gw_type, friendly_error(command, &err));
                }
            }
            if loaded {
                let count = self.gateways.get(&gw_type).map(Vec::len).unwrap_or(0);
                crate::shell::logger::info(&format!(
                    "gateway list loaded: {gw_type:?} ({count} gateways)"
                ));
                self.record_connected_exit();
            } else if failed {
                crate::shell::logger::warn(&format!("gateway list failed: {gw_type:?}"));
            } else {
                crate::shell::logger::warn(&format!("gateway list empty: {gw_type:?}"));
            }
            if self.refresh_wait == Some(gw_type) {
                self.refresh_wait = None;
                self.refresh_busy = false;
                self.refresh_watchdog = None;
                let exit_type = self
                    .config
                    .as_ref()
                    .map(|config| VpnMode::from_config(config).gateway_type(Hop::Exit));
                if exit_type == Some(gw_type) {
                    if loaded {
                        self.refresh_exit();
                    } else {
                        self.push_notice(
                            NoticeKind::Danger,
                            "Exit locations are not available yet. Try again in a moment.",
                        );
                    }
                }
            }
            return;
        }
        if let Some((pending_id, tunnel_type)) = self.pending_recent
            && pending_id == id
        {
            self.pending_recent = None;
            if let Ok(CommandOutput::RecentGateways {
                tunnel_type: ty,
                recent,
            }) = result
                && ty == tunnel_type
            {
                self.recent = Some((ty, recent));
            }
            return;
        }
        if self.pending_socks5_status == Some(id) {
            self.pending_socks5_status = None;
            match result {
                Ok(CommandOutput::Socks5Status(status)) => {
                    self.socks5_status = Some(status);
                    self.socks5_status_retry_after = None;
                }
                _ => {
                    self.socks5_status_retry_after = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            return;
        }
        if self.pending_socks5_action == Some(id) {
            self.pending_socks5_action = None;
            self.socks5_desired = None;
            match result {
                Ok(_) => {
                    self.socks5_status = None;
                    self.request_socks5_status();
                }
                Err(err) => {
                    let text = friendly_error(command, &err);
                    self.push_notice(NoticeKind::Danger, text);
                }
            }
            return;
        }
        if self.pending_stats_seed_reset == Some(id) {
            self.pending_stats_seed_reset = None;
            match result {
                Ok(_) => self.push_notice(
                    NoticeKind::Info,
                    "Statistics identity reset. A new anonymous seed will be used.",
                ),
                Err(err) => {
                    let text = friendly_error(command, &err);
                    self.push_notice(NoticeKind::Danger, text);
                }
            }
            return;
        }
        if self.account_ui.pending_account_refresh == Some(id) {
            self.account_ui.pending_account_refresh = None;
            self.account_ui.account_refreshing = false;
            match result {
                Ok(_) => self.request_account_details(),
                Err(err) => {
                    let text = friendly_error(command, &err);
                    self.push_notice(NoticeKind::Danger, text);
                }
            }
            return;
        }
        if self.account_ui.pending_account_state == Some(id) {
            self.account_ui.pending_account_state = None;
            match result {
                Ok(CommandOutput::AccountState(state)) => {
                    if matches!(state, AccountControllerState::LoggedOut) {
                        self.account_ui.account_id = None;
                        self.account_ui.account_summary = None;
                    }
                    self.account = Some(state);
                }
                Err(_) => self.account_ui.account_details_requested = false,
                Ok(_) => {}
            }
            return;
        }
        if self.account_ui.pending_account_id == Some(id) {
            self.account_ui.pending_account_id = None;
            match result {
                Ok(CommandOutput::AccountId(id)) => self.account_ui.account_id = id,
                Err(_) => self.account_ui.account_details_requested = false,
                Ok(_) => {}
            }
            return;
        }
        if self.account_ui.pending_account_summary == Some(id) {
            self.account_ui.pending_account_summary = None;
            match result {
                Ok(CommandOutput::AccountSummary(summary)) => {
                    self.account_ui.account_summary = summary
                }
                Err(_) => self.account_ui.account_details_requested = false,
                Ok(_) => {}
            }
            return;
        }
        if self.account_ui.pending_account_links == Some(id) {
            self.account_ui.pending_account_links = None;
            if let Ok(CommandOutput::AccountLinks(links)) = result {
                self.account_ui.account_links = Some(links);
            }
            return;
        }
        if self.account_ui.pending_forget == Some(id) {
            self.account_ui.pending_forget = None;
            self.account_ui.forget_busy = false;
            match result {
                Ok(_) => {
                    self.account = Some(AccountControllerState::LoggedOut);
                    self.account_ui.account_id = None;
                    self.account_ui.account_summary = None;
                    self.account_ui.account_details_requested = false;
                }
                Err(err) => {
                    let text = friendly_error(command, &err);
                    self.push_notice(NoticeKind::Danger, text);
                }
            }
            return;
        }
        if let Err(err) = result {
            if matches!(command, "Load gateways" | "Load recent gateways") {
                return;
            }
            let text = friendly_error(command, &err);
            self.push_notice(NoticeKind::Danger, text);
        }
    }

    fn refresh_status(&mut self) {
        self.status = status::status_info(
            self.daemon.as_ref(),
            self.tunnel.as_ref(),
            self.tunnel_error.as_deref(),
        );
        if self.trace && self.last_status.as_ref() != Some(&self.status) {
            println!("[ui] status: {}", self.status.tooltip());
            self.last_status = Some(self.status.clone());
        }
    }

    // ── actions (UI thread -> command channel) ──────────────────────────────

    pub fn connect(&mut self) {
        if self.busy_connect {
            return;
        }
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::Connect));
        match id {
            Some(id) => {
                self.busy_connect = true;
                self.tunnel_error = None;
                self.pending_connect = Some(id);
                self.disconnect_requested = false;
            }
            None => {
                self.tunnel_error = Some("The VPN service bridge is not running.".to_owned());
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    /// Reconnects the tunnel in place (daemon-side `reconnect_tunnel`):
    /// used after Refresh / Locations apply changes the exit while connected
    /// so the new selection takes effect immediately.
    pub fn request_reconnect(&mut self) {
        if self.pending_reconnect.is_some() {
            return;
        }
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::ReconnectTunnel));
        match id {
            Some(id) => {
                self.pending_reconnect = Some(id);
                self.busy_connect = true;
            }
            None => {
                let text = friendly_error("Reconnect", "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    /// True when a tunnel is up (Connected or still Connecting).
    pub fn tunnel_active(&self) -> bool {
        matches!(
            self.tunnel,
            Some(TunnelState::Connected { .. } | TunnelState::Connecting { .. })
        )
    }

    pub fn disconnect(&mut self) {
        if self.busy_connect {
            return;
        }
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::Disconnect));
        match id {
            Some(id) => {
                self.busy_connect = true;
                self.pending_disconnect = Some(id);
                // A manual disconnect cancels any watchdog restart cycle
                // (the watchdog re-arms its flags right after calling this).
                self.connect_watchdog_fired = false;
                self.connect_auto_reconnect = false;
                // Intentional disconnect also cancels any unexpected-drop
                // auto-reconnect cycle (the watchdog re-arms its own flags
                // right after calling this).
                self.disconnect_requested = true;
                self.was_connected = false;
                self.drop_reconnect_attempts = 0;
                self.drop_reconnect_at_ms = None;
            }
            None => {
                self.push_notice(NoticeKind::Danger, "The VPN service bridge is not running.");
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    /// Best-effort Disconnect used when quit is forced while a busy connect
    /// command is still in flight. Bypasses the normal busy guard, is
    /// fire-and-forget (no pending request/busy bookkeeping, no wait, no
    /// notice), and is a no-op when the bridge is gone.
    pub fn disconnect_for_quit(&self) {
        if let Some(bridge) = self.bridge.as_ref() {
            let _ = bridge.send(Command::Disconnect);
        }
    }

    pub fn set_mode(&mut self, mode: VpnMode) {
        // Phase 3 hook: serialize mode changes with an in-flight location apply.
        if self.locations_ui.pending_apply.is_some() {
            self.push_notice(NoticeKind::Warn, "Wait for the location change to finish.");
            return;
        }
        // Only one SetMode may be in flight; later clicks are ignored until
        // its result reconciles the optimistic value. This prevents stale
        // overlapping rollbacks from overwriting a newer mode.
        if self.pending_mode.is_some() {
            return;
        }
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if VpnMode::from_config(config) == mode {
            return;
        }
        let previous_two_hop = config.enable_two_hop;
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::SetMode(mode.tunnel_type())));
        match id {
            Some(id) => {
                if let Some(config) = self.config.as_mut() {
                    config.enable_two_hop = mode == VpnMode::Wg;
                }
                self.pending_mode = Some(PendingMode {
                    id,
                    desired: mode,
                    previous_two_hop,
                });
                self.ensure_gateways_for_mode(mode);
                self.ensure_recent(mode);
            }
            None => {
                let text = friendly_error("Change mode", "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    // ── settings actions (Phase 4) ──────────────────────────────────────────

    fn apply_bool_setting(&mut self, field: SettingField, desired: bool) {
        let (current, command, label) = {
            let Some(config) = self.config.as_ref() else {
                return;
            };
            match field {
                SettingField::AllowLan => (
                    config.allow_lan,
                    Command::SetAllowLan(desired),
                    "Set LAN access",
                ),
                SettingField::DisableIpv6 => (
                    config.disable_ipv6,
                    Command::SetDisableIpv6(desired),
                    "Set IPv6",
                ),
                SettingField::EnableAdBlocking => (
                    config.enable_ad_blocking,
                    Command::SetEnableAdBlocking(desired),
                    "Set ad blocking",
                ),
                SettingField::EnableConflictDetection => (
                    config.enable_conflict_detection,
                    Command::SetEnableConflictDetection(desired),
                    "Set conflict detection",
                ),
                SettingField::LockdownMode => (
                    config.lockdown_mode,
                    Command::SetLockdownMode(desired),
                    "Set lockdown",
                ),
                SettingField::AutoConnect => (
                    config.auto_connect,
                    Command::SetAutoConnect(desired),
                    "Set auto-connect",
                ),
                _ => return,
            }
        };
        if current == desired {
            return;
        }
        let id = self.bridge.as_ref().and_then(|bridge| bridge.send(command));
        match id {
            Some(id) => {
                if let Some(config) = self.config.as_mut() {
                    match field {
                        SettingField::AllowLan => config.allow_lan = desired,
                        SettingField::DisableIpv6 => config.disable_ipv6 = desired,
                        SettingField::EnableAdBlocking => config.enable_ad_blocking = desired,
                        SettingField::EnableConflictDetection => {
                            config.enable_conflict_detection = desired
                        }
                        SettingField::LockdownMode => config.lockdown_mode = desired,
                        SettingField::AutoConnect => config.auto_connect = desired,
                        _ => {}
                    }
                }
                let revision = self.config_revision;
                self.account_ui
                    .insert_pending(id, field, SettingValue::Bool(current), revision);
            }
            None => {
                let text = friendly_error(label, "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    pub fn set_allow_lan(&mut self, enabled: bool) {
        self.apply_bool_setting(SettingField::AllowLan, enabled);
    }

    /// The daemon stores `disable_ipv6`; the UI exposes the inverted
    /// "Enable IPv6" toggle like legacy `Settings.tsx`.
    pub fn set_disable_ipv6(&mut self, disabled: bool) {
        self.apply_bool_setting(SettingField::DisableIpv6, disabled);
    }

    pub fn set_ad_blocking(&mut self, enabled: bool) {
        self.apply_bool_setting(SettingField::EnableAdBlocking, enabled);
    }

    pub fn set_conflict_detection(&mut self, enabled: bool) {
        self.apply_bool_setting(SettingField::EnableConflictDetection, enabled);
    }

    pub fn set_lockdown_mode(&mut self, enabled: bool) {
        self.apply_bool_setting(SettingField::LockdownMode, enabled);
    }

    pub fn set_auto_connect(&mut self, enabled: bool) {
        self.apply_bool_setting(SettingField::AutoConnect, enabled);
    }

    pub fn set_bridge_mode(&mut self, mode: BridgeMode) {
        let Some(previous) = self.config.as_ref().map(|config| config.bridge_mode) else {
            return;
        };
        if previous == mode {
            return;
        }
        let label = "Set bridge mode";
        let command = Command::SetBridgeMode(mode);
        match self.bridge.as_ref().and_then(|bridge| bridge.send(command)) {
            Some(id) => {
                if let Some(config) = self.config.as_mut() {
                    config.bridge_mode = mode;
                }
                let revision = self.config_revision;
                self.account_ui.insert_pending(
                    id,
                    SettingField::BridgeMode,
                    SettingValue::BridgeMode(previous),
                    revision,
                );
            }
            None => {
                let text = friendly_error(label, "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    /// Legacy `selectExitClass`: the preference is always remembered locally;
    /// when the exit is automatic/country/region the daemon class flags are
    /// updated too, while a pinned/random exit only changes the browse pref.
    /// Delegates to the single revision-guarded Locations implementation so
    /// Settings and Locations share one code path.
    pub fn select_exit_class(&mut self, pref: ExitClass) {
        crate::screens::locations::set_exit_class(self, pref);
    }

    /// Persists the current exit-class preference (no-op in unit tests).
    /// Called from Locations at every `exit_class_pref` mutation, including
    /// optimistic updates and rollbacks, so the stored value always matches
    /// the in-memory preference.
    pub(crate) fn persist_exit_class_pref(&self) {
        if self.exit_class_persist {
            crate::screens::locations::save_exit_class_pref(self.exit_class_pref);
        }
    }

    /// Sets "reset used servers on Refresh" and persists it (app-side pref).
    pub fn set_reset_used_on_refresh(&mut self, value: bool) {
        self.reset_used_on_refresh = value;
        if self.reset_used_persist {
            crate::screens::locations::save_reset_used_on_refresh(value);
        }
    }

    // ── wave 5 settings actions ─────────────────────────────────────────────

    /// Sends one settings command optimistically: `mutate` is applied to the
    /// config snapshot immediately and `previous` is restored on failure. The
    /// caller checks `current != desired` first so no duplicate RPCs are sent.
    fn send_setting(
        &mut self,
        field: SettingField,
        previous: SettingValue,
        command: Command,
        label: &'static str,
        mutate: impl FnOnce(&mut VpnServiceConfig),
    ) {
        match self.bridge.as_ref().and_then(|bridge| bridge.send(command)) {
            Some(id) => {
                if let Some(config) = self.config.as_mut() {
                    mutate(config);
                }
                let revision = self.config_revision;
                self.account_ui
                    .insert_pending(id, field, previous, revision);
            }
            None => {
                let text = friendly_error(label, "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    fn bool_setting(&mut self, field: SettingField, command: Command, label: &'static str) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let current = match field {
            SettingField::Netstack => config.netstack,
            SettingField::TwoHop => config.enable_two_hop,
            SettingField::EnableGeoLocation => {
                config
                    .gateway_selection_algorithm_config
                    .enable_geo_location
            }
            SettingField::GatewayIndependence => config.gateway_independence.active(),
            SettingField::GatewayIndependenceNotifications => {
                config.gateway_independence.enable_notifications
            }
            SettingField::NetworkStatsEnabled => config.network_stats.enabled,
            SettingField::NetworkStatsAllowDisconnected => config.network_stats.allow_disconnected,
            SettingField::SplitTunnelEnabled => config.split_tunnel.enabled,
            SettingField::GeoExclusionEnabled => config.geo_exclusion.enabled,
            SettingField::CustomDnsEnabled => config.custom_dns.enabled,
            SettingField::EnableQuad9 => config.default_dns.enable_quad9,
            _ => return,
        };
        let desired = match &command {
            Command::SetEnableTwoHop(value)
            | Command::SetNetstack(value)
            | Command::SetEnableGeoLocation(value)
            | Command::SetGatewayIndependence(value)
            | Command::SetGatewayIndependenceNotifications(value)
            | Command::NetworkStatsSetEnabled(value)
            | Command::NetworkStatsAllowDisconnected(value)
            | Command::SplitTunnelSetEnabled(value)
            | Command::GeoExclusionSetEnabled(value)
            | Command::SetEnableCustomDns(value)
            | Command::SetEnableQuad9(value) => *value,
            _ => return,
        };
        if current == desired {
            return;
        }
        let previous = match field {
            SettingField::GatewayIndependence | SettingField::GatewayIndependenceNotifications => {
                SettingValue::GatewayIndependence(config.gateway_independence.clone())
            }
            SettingField::NetworkStatsEnabled | SettingField::NetworkStatsAllowDisconnected => {
                SettingValue::NetworkStats(config.network_stats.clone())
            }
            _ => SettingValue::Bool(current),
        };
        crate::shell::logger::info(&format!("setting change: {label} {current} -> {desired}"));
        self.send_setting(field, previous, command, label, |config| match field {
            SettingField::TwoHop => config.enable_two_hop = desired,
            SettingField::Netstack => config.netstack = desired,
            SettingField::EnableGeoLocation => {
                config
                    .gateway_selection_algorithm_config
                    .enable_geo_location = desired
            }
            SettingField::GatewayIndependence => config.gateway_independence.set_enabled(desired),
            SettingField::GatewayIndependenceNotifications => {
                config.gateway_independence.enable_notifications = desired
            }
            SettingField::NetworkStatsEnabled => config.network_stats.enabled = desired,
            SettingField::NetworkStatsAllowDisconnected => {
                config.network_stats.allow_disconnected = desired
            }
            SettingField::SplitTunnelEnabled => config.split_tunnel.enabled = desired,
            SettingField::GeoExclusionEnabled => config.geo_exclusion.enabled = desired,
            SettingField::CustomDnsEnabled => config.custom_dns.enabled = desired,
            SettingField::EnableQuad9 => config.default_dns.enable_quad9 = desired,
            _ => {}
        });
    }

    pub fn set_netstack(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::Netstack,
            Command::SetNetstack(enabled),
            "Set netstack",
        );
    }

    /// Two-hop routing is a WireGuard-mode choice; in mixnet mode the tunnel is
    /// always two-hop (the Settings screen disables the toggle there).
    pub fn set_two_hop(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::TwoHop,
            Command::SetEnableTwoHop(enabled),
            "Set two-hop",
        );
    }

    /// Applies mixnet traffic tuning as a one-step chain so the Settings draft
    /// is cleared on the authoritative success and restored on failure, like
    /// the other editors. The daemon validates the ranges (`invalid_argument`
    /// on bad values) and the bridge remaps that error to a fixed code.
    pub fn apply_mixnet_traffic(&mut self, mixnet_traffic: MixnetTrafficConfig) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.mixnet_traffic == mixnet_traffic {
            return;
        }
        let previous = config.mixnet_traffic.clone();
        self.start_chain(
            ChainKind::Mixnet,
            vec![ChainStep {
                field: SettingField::MixnetTraffic,
                previous: SettingValue::MixnetTraffic(previous),
                command: Command::SetMixnetTraffic(mixnet_traffic),
            }],
        );
    }

    pub fn set_fronting_mode(&mut self, mode: FrontingMode) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.fronting_mode == mode {
            return;
        }
        self.send_setting(
            SettingField::FrontingMode,
            SettingValue::FrontingMode(config.fronting_mode),
            Command::SetFrontingMode(mode),
            "Set fronting",
            |config| config.fronting_mode = mode,
        );
    }

    /// `None` keeps the daemon's automatic transport preference
    /// (QUIC-first-then-fallback); a value pins one transport.
    pub fn set_transport_preference(&mut self, preference: Option<BridgeTransport>) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.transport_preference == preference {
            return;
        }
        self.send_setting(
            SettingField::TransportPreference,
            SettingValue::TransportPreference(config.transport_preference),
            Command::SetTransportPreference(preference),
            "Set bridge transport",
            |config| config.transport_preference = preference,
        );
    }

    pub fn set_enable_geo_location(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::EnableGeoLocation,
            Command::SetEnableGeoLocation(enabled),
            "Set gateway geo-location",
        );
    }

    /// `set_enable_gateway_independence` sets all three independence flags at
    /// once (`GatewayIndependence::set_enabled`), so the optimistic write and
    /// the rollback restore the whole sub-struct.
    pub fn set_gateway_independence(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::GatewayIndependence,
            Command::SetGatewayIndependence(enabled),
            "Set gateway independence",
        );
    }

    pub fn set_gateway_independence_notifications(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::GatewayIndependenceNotifications,
            Command::SetGatewayIndependenceNotifications(enabled),
            "Set gateway independence notifications",
        );
    }

    pub fn set_network_stats_enabled(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::NetworkStatsEnabled,
            Command::NetworkStatsSetEnabled(enabled),
            "Set network statistics",
        );
    }

    pub fn set_network_stats_allow_disconnected(&mut self, allow: bool) {
        self.bool_setting(
            SettingField::NetworkStatsAllowDisconnected,
            Command::NetworkStatsAllowDisconnected(allow),
            "Set statistics when disconnected",
        );
    }

    pub fn set_enable_quad9(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::EnableQuad9,
            Command::SetEnableQuad9(enabled),
            "Set Quad9 DNS",
        );
    }

    /// Resets the network-statistics identity seed (new anonymous identity).
    pub fn reset_network_stats_seed(&mut self) {
        if self.pending_stats_seed_reset.is_some() {
            return;
        }
        self.pending_stats_seed_reset = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::NetworkStatsResetSeed));
        if self.pending_stats_seed_reset.is_none() {
            let text = friendly_error("Reset statistics identity", "Bridge unavailable");
            self.push_notice(NoticeKind::Danger, text);
        }
    }

    /// Fetches SOCKS5 status once (no-op while one is already known/in flight).
    pub fn ensure_socks5_status(&mut self) {
        if self.socks5_status.is_some()
            || self.pending_socks5_status.is_some()
            || self
                .socks5_status_retry_after
                .is_some_and(|retry| Instant::now() < retry)
        {
            return;
        }
        self.request_socks5_status();
    }

    fn request_socks5_status(&mut self) {
        if self.pending_socks5_status.is_some() {
            return;
        }
        self.pending_socks5_status = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::GetSocks5Status));
    }

    /// Enables the SOCKS5 proxy on the loopback default port (1080) routed
    /// via the configured exit, or disables it when `enabled` is false.
    pub fn set_socks5_enabled(&mut self, enabled: bool) {
        if self.pending_socks5_action.is_some() {
            return;
        }
        let command = if enabled {
            let Some(config) = self.config.as_ref() else {
                return;
            };
            Command::EnableSocks5(
                Socks5Settings {
                    listen_address: "127.0.0.1:1080".parse().ok(),
                },
                HttpRpcSettings {
                    listen_address: None,
                },
                config.exit_point.clone(),
            )
        } else {
            Command::DisableSocks5
        };
        self.pending_socks5_action = self.bridge.as_ref().and_then(|bridge| bridge.send(command));
        if self.pending_socks5_action.is_some() {
            self.socks5_desired = Some(enabled);
        }
        if self.pending_socks5_action.is_none() {
            let text = friendly_error("SOCKS5 proxy", "Bridge unavailable");
            self.push_notice(NoticeKind::Danger, text);
        }
    }

    pub fn set_split_tunnel_enabled(&mut self, enabled: bool) {
        self.bool_setting(
            SettingField::SplitTunnelEnabled,
            Command::SplitTunnelSetEnabled(enabled),
            "Set split tunneling",
        );
    }

    /// Queries `is_split_tunnel_supported` once per session (cached); the
    /// Settings screen hides the Split tunneling card until it answers `true`.
    /// A failed query is retried after a short backoff (see the result
    /// handler) rather than never.
    pub fn ensure_split_tunnel_supported(&mut self) {
        if self.account_ui.split_tunnel_supported.is_some()
            || self.account_ui.split_tunnel_query_attempted
            || self.account_ui.pending_split_tunnel_query.is_some()
            || self
                .account_ui
                .split_tunnel_query_retry_after
                .is_some_and(|retry_after| Instant::now() < retry_after)
        {
            return;
        }
        let Some(id) = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::SplitTunnelSupported))
        else {
            return;
        };
        self.account_ui.split_tunnel_query_attempted = true;
        self.account_ui.pending_split_tunnel_query = Some(id);
    }

    /// Starts an ordered settings apply chain. The first command is sent now
    /// with its optimistic config write; follow-ups are sent one at a time
    /// from `handle_command_result` and the first failure aborts the chain.
    fn start_chain(&mut self, kind: ChainKind, steps: Vec<ChainStep>) {
        if self.account_ui.pending_chain.is_some() {
            self.push_notice(NoticeKind::Warn, "Wait for the current change to finish.");
            return;
        }
        let mut steps = VecDeque::from(steps);
        let Some(first) = steps.pop_front() else {
            return;
        };
        let ChainStep {
            field,
            previous,
            command,
        } = first;
        let label = command.label();
        // Optimistic write lands before the command is queued; if the bridge
        // is unavailable the step's `previous` value is rolled back below.
        if let Some(config) = self.config.as_mut() {
            optimistic_write_for_command(config, field, &command);
        }
        let Some(id) = self.bridge.as_ref().and_then(|bridge| bridge.send(command)) else {
            self.rollback_setting(field, previous);
            let text = friendly_error(label, "Bridge unavailable");
            self.push_notice(NoticeKind::Danger, text);
            self.mark_bridge_down("The VPN service bridge is not running.");
            return;
        };
        let config_revision = self.config_revision();
        self.account_ui.pending_chain = Some(PendingChain {
            kind,
            current_id: id,
            step_field: field,
            step_previous: previous,
            step_label: label,
            remaining: steps,
            config_revision,
        });
    }

    /// Applies custom DNS as an ordered chain: `SetEnableCustomDns` first,
    /// then `SetCustomDns`, aborting on the first failure and keeping the
    /// screen draft for retry.
    pub fn apply_custom_dns(&mut self, settings: CustomDnsSettings) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.custom_dns == settings {
            return;
        }
        let previous = config.custom_dns.clone();
        let steps = vec![
            ChainStep {
                field: SettingField::CustomDnsEnabled,
                previous: SettingValue::Bool(previous.enabled),
                command: Command::SetEnableCustomDns(settings.enabled),
            },
            ChainStep {
                field: SettingField::CustomDnsServers,
                previous: SettingValue::DnsServers(previous.dns_servers),
                command: Command::SetCustomDns(settings.dns_servers),
            },
        ];
        self.start_chain(ChainKind::CustomDns, steps);
    }

    /// Adds one split tunnel app immediately (single RPC, optimistic write
    /// with rollback on failure). Unlike the previous clear+re-add chain, a
    /// single add never briefly tunnels the currently excluded apps.
    pub fn add_split_tunnel_app(&mut self, path: String) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.split_tunnel.apps.iter().any(|app| app.path == path) {
            return;
        }
        let previous = SettingValue::SplitApps(config.split_tunnel.apps.clone());
        self.send_setting(
            SettingField::SplitTunnelApps,
            previous,
            Command::SplitTunnelAddApp(path.clone()),
            "Add split tunnel app",
            |config| {
                config
                    .split_tunnel
                    .apps
                    .push(nym_vpn_lib_types::SplitApp::new(path));
            },
        );
    }

    /// Removes one split tunnel app immediately (single RPC, optimistic
    /// write with rollback on failure).
    pub fn remove_split_tunnel_app(&mut self, path: String) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if !config.split_tunnel.apps.iter().any(|app| app.path == path) {
            return;
        }
        let previous = SettingValue::SplitApps(config.split_tunnel.apps.clone());
        self.send_setting(
            SettingField::SplitTunnelApps,
            previous,
            Command::SplitTunnelRemoveApp(path.clone()),
            "Remove split tunnel app",
            |config| config.split_tunnel.apps.retain(|app| app.path != path),
        );
    }

    /// True while a split tunnel app add/remove RPC is in flight.
    pub fn split_tunnel_apps_busy(&self) -> bool {
        self.account_ui
            .pending_settings
            .values()
            .any(|pending| pending.field == SettingField::SplitTunnelApps)
    }

    /// Applies the geo exclusion block as an ordered chain: enable flag,
    /// listen port, then excluded country codes.
    pub fn apply_geo_exclusion(&mut self, settings: GeoExclusionSettings) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config.geo_exclusion == settings {
            return;
        }
        let previous = config.geo_exclusion.clone();
        let steps = vec![
            ChainStep {
                field: SettingField::GeoExclusionEnabled,
                previous: SettingValue::Bool(previous.enabled),
                command: Command::GeoExclusionSetEnabled(settings.enabled),
            },
            ChainStep {
                field: SettingField::GeoExclusionListenPort,
                previous: SettingValue::ListenPort(previous.listen_port),
                command: Command::GeoExclusionSetListenPort(settings.listen_port),
            },
            ChainStep {
                field: SettingField::GeoExclusionCountries,
                previous: SettingValue::CountryList(previous.excluded_countries),
                command: Command::GeoExclusionSetCountries(settings.excluded_countries),
            },
        ];
        self.start_chain(ChainKind::GeoExclusion, steps);
    }

    fn rollback_setting(&mut self, field: SettingField, previous: SettingValue) {
        crate::shell::logger::warn(&format!(
            "setting rollback: {field:?} restored to previous value after failure"
        ));
        match (field, previous) {
            (SettingField::AllowLan, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.allow_lan = value;
                }
            }
            (SettingField::DisableIpv6, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.disable_ipv6 = value;
                }
            }
            (SettingField::EnableAdBlocking, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.enable_ad_blocking = value;
                }
            }
            (SettingField::EnableConflictDetection, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.enable_conflict_detection = value;
                }
            }
            (SettingField::LockdownMode, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.lockdown_mode = value;
                }
            }
            (SettingField::AutoConnect, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.auto_connect = value;
                }
            }
            (SettingField::BridgeMode, SettingValue::BridgeMode(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.bridge_mode = value;
                }
            }
            (SettingField::TwoHop, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.enable_two_hop = value;
                }
            }
            (SettingField::Netstack, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.netstack = value;
                }
            }
            (SettingField::CustomDnsEnabled, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.custom_dns.enabled = value;
                }
            }
            (SettingField::CustomDnsServers, SettingValue::DnsServers(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.custom_dns.dns_servers = value;
                }
            }
            (SettingField::MixnetTraffic, SettingValue::MixnetTraffic(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.mixnet_traffic = value;
                }
            }
            (SettingField::FrontingMode, SettingValue::FrontingMode(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.fronting_mode = value;
                }
            }
            (SettingField::TransportPreference, SettingValue::TransportPreference(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.transport_preference = value;
                }
            }
            (SettingField::EnableGeoLocation, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config
                        .gateway_selection_algorithm_config
                        .enable_geo_location = value;
                }
            }
            (SettingField::GatewayIndependence, SettingValue::GatewayIndependence(value))
            | (
                SettingField::GatewayIndependenceNotifications,
                SettingValue::GatewayIndependence(value),
            ) => {
                if let Some(config) = self.config.as_mut() {
                    config.gateway_independence = value;
                }
            }
            (SettingField::NetworkStatsEnabled, SettingValue::NetworkStats(value))
            | (SettingField::NetworkStatsAllowDisconnected, SettingValue::NetworkStats(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.network_stats = value;
                }
            }
            (SettingField::SplitTunnelEnabled, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.split_tunnel.enabled = value;
                }
            }
            (SettingField::SplitTunnelApps, SettingValue::SplitApps(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.split_tunnel.apps = value;
                }
            }
            (SettingField::GeoExclusionEnabled, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.geo_exclusion.enabled = value;
                }
            }
            (SettingField::GeoExclusionListenPort, SettingValue::ListenPort(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.geo_exclusion.listen_port = value;
                }
            }
            (SettingField::GeoExclusionCountries, SettingValue::CountryList(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.geo_exclusion.excluded_countries = value;
                }
            }
            (SettingField::EnableQuad9, SettingValue::Bool(value)) => {
                if let Some(config) = self.config.as_mut() {
                    config.default_dns.enable_quad9 = value;
                }
            }
            _ => {}
        }
    }

    // ── account actions (Phase 4) ───────────────────────────────────────────

    /// Advances (or aborts) an ordered settings chain after one step's
    /// `CommandResult`.
    fn handle_chain_result(&mut self, id: RequestId, result: Result<CommandOutput, String>) {
        let mut chain = self
            .account_ui
            .pending_chain
            .take()
            .expect("pending chain exists when its step result arrives");
        debug_assert_eq!(chain.current_id, id);
        match result {
            Ok(_) => {
                if let Some(next) = chain.remaining.pop_front() {
                    let label = next.command.label();
                    // Optimistic write for this step lands before the command
                    // is queued; rollback on failure restores `previous`.
                    if let Some(config) = self.config.as_mut() {
                        optimistic_write_for_command(config, next.field, &next.command);
                    }
                    match self
                        .bridge
                        .as_ref()
                        .and_then(|bridge| bridge.send(next.command))
                    {
                        Some(next_id) => {
                            chain.current_id = next_id;
                            chain.step_field = next.field;
                            chain.step_previous = next.previous;
                            chain.step_label = label;
                            self.account_ui.pending_chain = Some(chain);
                        }
                        None => {
                            // The bridge is gone mid-chain: roll the unsent
                            // step's optimistic value back and keep the draft.
                            self.rollback_setting(next.field, next.previous);
                            let text = friendly_error(label, "Bridge unavailable");
                            self.push_notice(NoticeKind::Danger, text);
                            self.mark_bridge_down("The VPN service bridge is not running.");
                        }
                    }
                } else {
                    // Chain finished successfully: let the Settings screen
                    // mark its draft clean (config events stay authoritative).
                    crate::screens::settings::finish_chain(self, chain.kind);
                }
            }
            Err(err) => {
                let superseded = self.config_revision() != chain.config_revision;
                if !superseded {
                    self.rollback_setting(chain.step_field, chain.step_previous);
                }
                let text = friendly_error(chain.step_label, &err);
                self.push_notice(NoticeKind::Danger, text);
                // The draft is kept so the user can retry or cancel.
            }
        }
    }

    fn request_account_details(&mut self) {
        if !matches!(self.daemon, Some(DaemonState::Ok(_))) {
            return;
        }
        let mut queued = false;
        if self.account_ui.pending_account_state.is_none() {
            if let Some(id) = self
                .bridge
                .as_ref()
                .and_then(|bridge| bridge.send(Command::GetAccountState))
            {
                self.account_ui.pending_account_state = Some(id);
                queued = true;
            }
        }
        if self.account_ui.pending_account_id.is_none() {
            if let Some(id) = self
                .bridge
                .as_ref()
                .and_then(|bridge| bridge.send(Command::GetAccountId))
            {
                self.account_ui.pending_account_id = Some(id);
                queued = true;
            }
        }
        if self.account_ui.pending_account_summary.is_none() {
            if let Some(id) = self
                .bridge
                .as_ref()
                .and_then(|bridge| bridge.send(Command::GetAccountSummary))
            {
                self.account_ui.pending_account_summary = Some(id);
                queued = true;
            }
        }
        if queued {
            self.account_ui.account_details_requested = true;
        }
    }

    pub fn ensure_account_details(&mut self) {
        if self.account_ui.account_details_requested {
            return;
        }
        self.request_account_details();
    }

    pub fn ensure_account_links(&mut self) {
        if self.account_ui.account_links.is_some() || self.account_ui.onboarding.links_requested {
            return;
        }
        if let Some(id) = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::GetAccountLinks))
        {
            self.account_ui.onboarding.links_requested = true;
            self.account_ui.pending_account_links = Some(id);
        }
    }

    pub fn refresh_account(&mut self) {
        if self.account_ui.account_refreshing {
            return;
        }
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::RefreshAccount));
        match id {
            Some(id) => {
                self.account_ui.account_refreshing = true;
                self.account_ui.pending_account_refresh = Some(id);
            }
            None => {
                let text = friendly_error("Refresh account", "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    pub fn forget_account(&mut self) {
        if self.account_ui.forget_busy {
            return;
        }
        self.account_ui.settings_ui.confirm_forget = false;
        let id = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.send(Command::ForgetAccount));
        match id {
            Some(id) => {
                self.account_ui.forget_busy = true;
                self.account_ui.pending_forget = Some(id);
            }
            None => {
                let text = friendly_error("Forget device", "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    /// Sends the recovery phrase to the daemon only. The editor buffer is
    /// emptied and zeroized before the command is queued, and the phrase is
    /// moved into a zeroize-on-drop `SecretMnemonic` that is never retained in
    /// app state, logged or persisted.
    pub fn submit_onboarding(&mut self) {
        if self.account_ui.onboarding.busy {
            return;
        }
        let Some(phrase) = self.account_ui.onboarding.input.take_words() else {
            self.account_ui.onboarding.error =
                Some("Enter your 24-word recovery phrase.".to_owned());
            return;
        };
        self.account_ui.onboarding.error = None;
        let command = Command::AddAccount(SecretMnemonic::new(phrase));
        match self.bridge.as_ref().and_then(|bridge| bridge.send(command)) {
            Some(id) => {
                self.account_ui.onboarding.busy = true;
                self.account_ui.onboarding.pending = Some(id);
            }
            None => {
                self.account_ui.onboarding.error =
                    Some("The VPN service is not reachable.".to_owned());
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    pub fn retry_bridge(&mut self, ctx: &egui::Context) {
        if self.bridge.as_ref().is_some_and(Bridge::is_alive) {
            if let Some(bridge) = &self.bridge {
                bridge.retry();
            }
            return;
        }
        // The bridge thread is gone: restart it so Retry actually reconnects.
        self.reset_bridge_pending();
        self.daemon = None;
        self.bridge = Some(Bridge::spawn(ctx.clone(), self.trace));
        self.refresh_status();
    }

    pub(crate) fn record_exit(&mut self, code: &str) {
        nodes::record_exit_location(&mut self.exit_history, code, Self::now_ms());
        if self.exit_history_persist {
            crate::screens::locations::save_exit_history(&self.exit_history);
        }
    }

    /// Records the live exit country once both the tunnel state and the
    /// gateway list are available (legacy `exitCountryFromTunnel`).
    fn record_connected_exit(&mut self) {
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let mode = VpnMode::from_config(config);
        let Some(TunnelState::Connected { connection_data }) = self.tunnel.as_ref() else {
            return;
        };
        let exit_type = mode.gateway_type(Hop::Exit);
        let code = self
            .gateways
            .get(&exit_type)
            .and_then(|list| nodes::find_gateway(list, &connection_data.exit_gateway.id))
            .and_then(nodes::gateway_country_code)
            .map(str::to_owned)
            .or_else(|| connection_data.exit_gateway.country_code.clone());
        if let Some(code) = code {
            self.record_exit(&code);
        }
    }

    /// Top-bar Refresh: picks a random eligible exit country that is neither
    /// the current exit nor used within the last 24h (like legacy
    /// `refreshExit` / `pickFreshExitLocation`), restores the saved exit-class
    /// flags and sets the country exit. All daemon work stays on the bridge
    /// thread; the config is updated optimistically and restored on failure.
    pub fn refresh_exit(&mut self) {
        if self.refresh_busy {
            return;
        }
        let Some(config) = self.config.as_ref() else {
            self.push_notice(
                NoticeKind::Danger,
                "VPN service not reachable — can't refresh exit.",
            );
            return;
        };
        let mode = VpnMode::from_config(config);
        let exit_type = mode.gateway_type(Hop::Exit);
        let pref = self.exit_class_pref;

        if self.gateways_for(exit_type).is_empty() {
            self.refresh_busy = true;
            self.refresh_wait = Some(exit_type);
            self.refresh_watchdog = Some(Instant::now());
            self.ensure_gateways_for_mode(mode);
            if self.gateways_error.contains_key(&exit_type)
                && !self.gateways_loading.contains(&exit_type)
            {
                self.refresh_wait = None;
                self.refresh_watchdog = None;
                self.refresh_busy = false;
                self.push_notice(
                    NoticeKind::Danger,
                    "Exit locations are not available yet. Try again in a moment.",
                );
            }
            return;
        }

        let candidates = nodes::refresh_exit_candidates(self.gateways_for(exit_type), pref);
        if candidates.is_empty() {
            let text = if pref.is_any() {
                "No exit locations are available.".to_owned()
            } else {
                format!(
                    "No {} exit locations are available.",
                    pref.label().to_ascii_lowercase()
                )
            };
            self.push_notice(NoticeKind::Warn, text);
            return;
        }

        let current_code = {
            let config = self.config.as_ref().expect("config checked above");
            let mut code =
                nodes::resolve_exit(&config.exit_point, self.gateways_for(exit_type)).country_code;
            if code.is_none() {
                code = nodes::live_gateways(self.tunnel.as_ref())
                    .exit
                    .and_then(|info| info.country_code.clone());
            }
            code
        };
        let now_ms = Self::now_ms();
        nodes::prune_exit_history(&mut self.exit_history, now_ms);
        // With "reset used servers on Refresh" on, pick against a scratch
        // empty history (current exit still excluded by the picker); the
        // real history is cleared only when the refresh succeeds.
        let pick = if self.reset_used_on_refresh {
            nodes::pick_fresh_exit_location(
                &candidates,
                current_code.as_deref(),
                &HashMap::new(),
                now_ms,
                random_fraction(),
            )
        } else {
            nodes::pick_fresh_exit_location(
                &candidates,
                current_code.as_deref(),
                &self.exit_history,
                now_ms,
                random_fraction(),
            )
        };
        let code = match pick {
            nodes::ExitPick::Fresh { code } => code,
            nodes::ExitPick::NoFresh { retry_in_ms } => {
                let text = match retry_in_ms {
                    Some(ms) => format!(
                        "Every eligible exit location was used within the last 24h. A fresh one is available in {}.",
                        nodes::format_relative_time(ms)
                    ),
                    None => "No other eligible exit locations are available.".to_owned(),
                };
                self.push_notice(NoticeKind::Warn, text);
                return;
            }
        };

        crate::shell::logger::info(&format!(
            "refresh: picked exit country {code} (class {pref:?}, reset_used={}, current={current_code:?})",
            self.reset_used_on_refresh
        ));
        let name = nodes::country_name(&code);
        let Some((previous_exit, previous_residential, previous_datacenter)) =
            self.config.as_ref().map(|config| {
                (
                    config.exit_point.clone(),
                    config.residential_exit,
                    config.datacenter_exit,
                )
            })
        else {
            return;
        };
        let (residential, datacenter) = match pref {
            ExitClass::Any => (false, false),
            ExitClass::Residential => (true, false),
            ExitClass::Datacenter => (false, true),
        };
        let country = ExitPoint::Country {
            two_letter_iso_country_code: code.clone(),
        };
        if let Some(config) = self.config.as_mut() {
            config.exit_point = country.clone();
            config.residential_exit = residential;
            config.datacenter_exit = datacenter;
        }
        // Legacy `selectNode` for a filtered exit restores the saved class
        // preference first, then sets the country node, in that order.
        let ids = self.bridge.as_ref().and_then(|bridge| {
            let class_id = bridge.send(Command::SetExitClass(pref))?;
            let exit_id = bridge.send(Command::SetExitPoint(country));
            Some((class_id, exit_id))
        });
        match ids {
            Some((class_id, Some(exit_id))) => {
                self.pending_refresh = Some(PendingRefresh {
                    class_id,
                    exit_id,
                    previous_exit,
                    previous_residential,
                    previous_datacenter,
                    code,
                    name,
                    class_done: false,
                    exit_done: false,
                    error: None,
                    reconnect: self.tunnel_active(),
                    reset_used: self.reset_used_on_refresh,
                });
                self.refresh_busy = true;
                self.refresh_watchdog = Some(Instant::now());
            }
            _ => {
                if let Some(config) = self.config.as_mut() {
                    config.exit_point = previous_exit;
                    config.residential_exit = previous_residential;
                    config.datacenter_exit = previous_datacenter;
                }
                let text = friendly_error("Set exit", "Bridge unavailable");
                self.push_notice(NoticeKind::Danger, text);
                self.mark_bridge_down("The VPN service bridge is not running.");
            }
        }
    }

    // ── map animation ───────────────────────────────────────────────────────

    pub fn animate_main_to(&mut self, target: MapView, now: f64) {
        let target = target.clamp();
        if same_view(self.view, target) {
            self.view = target;
            self.anim = None;
            return;
        }
        self.anim = Some(Anim {
            from: self.view,
            to: target,
            start: now,
            duration: 0.24,
        });
    }

    fn step_animation(&mut self, now: f64) {
        let Some(anim) = self.anim else { return };
        let t = (((now - anim.start) / anim.duration).clamp(0.0, 1.0)) as f32;
        let k = 1.0 - (1.0 - t).powi(3);
        let view = MapView {
            x: anim.from.x + (anim.to.x - anim.from.x) * k,
            y: anim.from.y + (anim.to.y - anim.from.y) * k,
            width: anim.from.width + (anim.to.width - anim.from.width) * k,
            height: anim.from.height + (anim.to.height - anim.from.height) * k,
        }
        .clamp();
        self.view = view;
        if t >= 1.0 {
            self.anim = None;
        }
    }

    // ── top bar ─────────────────────────────────────────────────────────────

    pub fn top_bar(&mut self, ctx: &egui::Context, now: f64) {
        let retry_available = self.retry_available();
        let connected = matches!(self.tunnel, Some(TunnelState::Connected { .. }));
        // While connecting, pulse the Connect tab amber so progress is
        // visible from Locations/Settings too (the tab is inactive there).
        let connecting = matches!(self.tunnel, Some(TunnelState::Connecting { .. }));
        let pulse_phase = 0.5 + 0.5 * (now * std::f64::consts::TAU * 0.8).sin();
        let connect_pulse =
            connecting.then(|| theme::WARN.gamma_multiply(0.45 + 0.55 * pulse_phase as f32));
        if connecting {
            // ~20fps is plenty for the pulse; avoid a full-rate spin if a
            // connect attempt wedges in the Connecting state.
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let mut retry_clicked = false;
        let mut refresh_clicked = false;
        let mut picked_screen = None;

        egui::TopBottomPanel::top("top")
            .exact_height(theme::TOP_BAR_HEIGHT)
            .frame(egui::Frame::NONE.fill(theme::BG_ELEVATED))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter().clone();
                painter.line_segment(
                    [rect.left_bottom(), rect.right_bottom()],
                    Stroke::new(1.0_f32, theme::LINE),
                );

                // Left: Refresh (fresh exit location).
                let refresh_size = buttons::refresh_button_size(ui, self.refresh_busy);
                let refresh_rect = Rect::from_center_size(
                    pos2(rect.left() + 20.0 + refresh_size.x * 0.5, rect.center().y),
                    refresh_size,
                );
                let refresh_resp =
                    buttons::refresh_button_at(ui, refresh_rect, self.refresh_busy, now);
                let refresh_resp = tooltips::attach_tooltip(
                    refresh_resp,
                    "Change to a fresh exit location - none used in the last 24 hours is picked again",
                );
                if refresh_resp.clicked() {
                    refresh_clicked = true;
                }

                // Center: navigation pill.
                let tabs = [
                    (Screen::Connect, "Connect", Icon::Power),
                    (Screen::Locations, "Locations", Icon::Globe),
                    (Screen::Settings, "Settings", Icon::Gear),
                ];
                let sizes: Vec<Vec2> = tabs
                    .iter()
                    .map(|(screen, label, _)| {
                        buttons::nav_button_size(
                            ui,
                            label,
                            *screen == Screen::Connect && connected,
                        )
                    })
                    .collect();
                let nav_gap = 2.0;
                let nav_pad = 4.0;
                let inner_w: f32 =
                    sizes.iter().map(|size| size.x).sum::<f32>() + nav_gap * (tabs.len() - 1) as f32;
                let nav_rect = Rect::from_center_size(
                    pos2(rect.center().x, rect.center().y),
                    vec2(inner_w + nav_pad * 2.0, 42.0),
                );
                painter.rect_filled(
                    nav_rect,
                    CornerRadius::same(21),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 8),
                );
                painter.rect_stroke(
                    nav_rect,
                    CornerRadius::same(21),
                    Stroke::new(1.0_f32, theme::LINE),
                    StrokeKind::Inside,
                );

                let mut x = nav_rect.left() + nav_pad;
                for (i, (screen, label, icon)) in tabs.iter().enumerate() {
                    let btn_rect =
                        Rect::from_min_size(pos2(x, nav_rect.top() + nav_pad), sizes[i]);
                    let live_dot = *screen == Screen::Connect && connected;
                    let pulse = if *screen == Screen::Connect && self.screen != Screen::Connect {
                        connect_pulse
                    } else {
                        None
                    };
                    let response = buttons::nav_button_at(
                        ui,
                        btn_rect,
                        label,
                        *icon,
                        self.screen == *screen,
                        live_dot,
                        pulse,
                    );
                    if response.clicked() {
                        picked_screen = Some(*screen);
                    }
                    x += sizes[i].x + nav_gap;
                }

                // Right: live status pill.
                let status = self.status.clone();
                let dot_tone = match status.tone {
                    Tone::Neutral => DotTone::Neutral,
                    Tone::Ok => DotTone::Ok,
                    Tone::Warn => DotTone::Warn,
                    Tone::Err => DotTone::Err,
                };
                let label_galley = painter.layout_no_wrap(
                    status.label.to_owned(),
                    theme::font(theme::FONT_SM),
                    theme::TEXT_DIM,
                );
                let retry_galley = retry_available.then(|| {
                    painter.layout_no_wrap(
                        "Retry".to_owned(),
                        theme::font(theme::FONT_SM),
                        theme::ACCENT_STRONG,
                    )
                });
                let dot_w = 8.0;
                let gap = 8.0;
                let retry_w = retry_galley
                    .as_ref()
                    .map(|galley| galley.size().x + 8.0)
                    .unwrap_or(0.0);
                let group_w = dot_w + gap + label_galley.size().x + retry_w;
                let start_x = (rect.right() - 20.0 - group_w).max(nav_rect.right() + 12.0);
                let center_y = rect.center().y;
                let group_rect = Rect::from_min_max(
                    pos2(start_x - 4.0, center_y - 14.0),
                    pos2(start_x + group_w + 4.0, center_y + 14.0),
                );
                badges::paint_dot(
                    &painter,
                    pos2(start_x + dot_w * 0.5, center_y),
                    dot_tone,
                    status.pulse,
                    now,
                );
                let label_x = start_x + dot_w + gap;
                painter.galley(
                    pos2(label_x, center_y - label_galley.size().y * 0.5),
                    label_galley.clone(),
                    theme::TEXT_DIM,
                );
                if let Some(retry_galley) = retry_galley {
                    let retry_x = label_x + label_galley.size().x + 8.0;
                    let retry_rect = Rect::from_center_size(
                        pos2(retry_x + retry_galley.size().x * 0.5, center_y),
                        retry_galley.size() + vec2(8.0, 10.0),
                    );
                    let retry_resp = ui.interact(
                        retry_rect,
                        egui::Id::new("top-retry"),
                        Sense::click(),
                    );
                    painter.galley(
                        pos2(retry_x, center_y - retry_galley.size().y * 0.5),
                        retry_galley.clone(),
                        theme::ACCENT_STRONG,
                    );
                    let underline_y = center_y + retry_galley.size().y * 0.5 - 1.0;
                    painter.line_segment(
                        [
                            pos2(retry_x, underline_y),
                            pos2(retry_x + retry_galley.size().x, underline_y),
                        ],
                        Stroke::new(1.0_f32, theme::ACCENT_STRONG),
                    );
                    if retry_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if retry_resp.clicked() {
                        retry_clicked = true;
                    }
                }
                let group_resp = ui.interact(
                    group_rect,
                    egui::Id::new("top-status"),
                    Sense::hover(),
                );
                group_resp.on_hover_ui(|ui| {
                    tooltips::tooltip_body(ui, Some(status.label), &status.detail);
                });
            });

        if let Some(screen) = picked_screen {
            self.screen = screen;
        }
        if retry_clicked {
            self.retry_bridge(ctx);
        }
        if refresh_clicked {
            self.refresh_exit();
        }
    }

    pub fn retry_available(&self) -> bool {
        matches!(
            self.daemon,
            Some(DaemonState::Down(_) | DaemonState::AuthDenied)
        )
    }

    pub fn notice_toast(&mut self, ctx: &egui::Context) {
        let Some(notice) = self.notice.clone() else {
            return;
        };
        let now_ms = Self::now_ms();
        if notice_expired(&notice, now_ms) {
            self.notice = None;
            return;
        }
        // Wake up when the notice expires so it dismisses even while idle.
        ctx.request_repaint_after(std::time::Duration::from_millis(
            (notice.expires_at_ms - now_ms).max(0) as u64,
        ));
        let (fill, border, text_color, icon_color) = match notice.kind {
            NoticeKind::Info => (
                theme::INFO_SOFT,
                theme::INFO_BORDER,
                theme::INFO_TEXT,
                theme::INFO,
            ),
            NoticeKind::Warn => (
                theme::WARN_SOFT,
                theme::WARN_BORDER,
                theme::WARN_TEXT,
                theme::WARN,
            ),
            NoticeKind::Danger => (
                theme::DANGER_SOFT,
                theme::DANGER_BORDER,
                theme::DANGER_TEXT,
                theme::DANGER,
            ),
        };
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("notice-toast"))
            .anchor(Align2::CENTER_TOP, vec2(0.0, 72.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(theme::RADIUS))
                    .inner_margin(egui::Margin::symmetric(14, 11))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 8],
                        blur: 16,
                        spread: 0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, 100),
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(660.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let (icon_rect, _) =
                                ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            crate::icons::paint_icon(
                                ui.painter(),
                                icon_rect.center(),
                                16.0,
                                Icon::Alert,
                                icon_color,
                                1.8 * 16.0 / 24.0,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(notice.text)
                                        .size(12.5)
                                        .color(text_color),
                                )
                                .wrap(),
                            );
                            ui.add_space(6.0);
                            if buttons::small_button(ui, "Dismiss", ButtonStyle::Ghost).clicked() {
                                dismiss = true;
                            }
                        });
                    });
            });
        if dismiss {
            self.notice = None;
        }
    }

    // ── diagnostics (--bench / --idle / --trace) ────────────────────────────

    fn run_bench(&mut self, ctx: &egui::Context, now: f64, frame_ms: f32) {
        let Some(bench) = &mut self.bench else { return };
        if bench.start == 0.0 {
            bench.start = now;
            println!("[bench] start: {}s", bench.duration);
        }
        bench.frames.push(frame_ms);

        let before = self.view.x;
        self.view = self.view.pan_by(bench.pan_dir * 6.0, 0.0);
        if (self.view.x - before).abs() < 0.001 {
            bench.pan_dir = -bench.pan_dir;
        }

        let elapsed = now - bench.start;
        if elapsed >= bench.last_report + 1.0 {
            let report: Vec<f32> = bench.frames.drain(..).collect();
            Bench::report(&format!("t={elapsed:.1}s"), &report);
            bench.last_report = elapsed;
        }

        if elapsed >= bench.duration {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
    }

    fn bench_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::OCEAN))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter().clone();
                let view = self.view;
                self.paint_world(&painter, rect, view, None, None, true);
            });
    }

    fn diagnostics_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_ELEVATED)
                    .inner_margin(egui::Margin::symmetric(16, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Drag to pan · Wheel to zoom · Double-click to zoom · +/-/0/arrows · Esc clears",
                        )
                        .small()
                        .color(theme::TEXT_DIM),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "updates: {}",
                                self.updates.load(Ordering::Relaxed)
                            ))
                            .small()
                            .monospace()
                            .color(theme::TEXT_DIM),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("{:.2} ms", self.frame_ms))
                                .small()
                                .monospace()
                                .color(theme::TEXT_DIM),
                        );
                        if self.animate_forever && self.frame_ms > 0.0 {
                            ui.label(
                                egui::RichText::new(format!("{:.0} fps", 1000.0 / self.frame_ms))
                                    .small()
                                    .monospace()
                                    .color(theme::ACCENT),
                            );
                        }
                        ui.separator();
                        ui.checkbox(&mut self.animate_forever, "Animate")
                            .on_hover_text("Repaint continuously to measure sustained frame rate");
                    });
                });
            });
    }

    // ── shared map painting ─────────────────────────────────────────────────

    /// Paints the world map for `view` inside `rect`, updating the shared mesh
    /// and drawing country outlines.
    pub fn paint_world(
        &mut self,
        painter: &egui::Painter,
        rect: Rect,
        view: MapView,
        hovered: Option<usize>,
        selected: Option<usize>,
        show_grid: bool,
    ) {
        let fit = view.fit(rect);
        // Keep any outer clip supplied by the caller (Connect clips the
        // oversized map frame to the visible stage, matching
        // `.connect-stage { overflow: hidden }`).
        let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        // No ocean fill here: the legacy SVG map is transparent, so Connect
        // shows the page background through the map and Locations paints its
        // own `.loc-stage` backdrop. The graticule group is rendered after the
        // country group in the legacy SVG, so grid lines sit above the land.
        // Dateline wrap: when the viewport extends past the right edge,
        // draw the world again shifted by +MAP_WIDTH (mesh + outlines), so
        // routes/markers framed on wrapped copies sit on real land.
        let offsets = view.wrap_offsets();
        for (i, off) in offsets.iter().enumerate() {
            let shifted_fit = if i == 0 {
                fit
            } else {
                MapFit {
                    offset: fit.offset + vec2(off * fit.scale, 0.0),
                    ..fit
                }
            };
            update_mesh(
                &mut self.mesh,
                &self.world,
                shifted_fit,
                rect,
                view,
                hovered,
                selected,
            );
            painter.add(Shape::mesh(self.mesh.clone()));
            paint_outlines(
                &painter,
                &self.world,
                hovered,
                selected,
                &view,
                shifted_fit,
                rect,
            );
        }
        if show_grid {
            paint_grid(&painter, &view, fit, rect);
        }
    }

    fn hover_tooltip(&self, ctx: &egui::Context) {
        let (Some(country_index), Some(pointer)) =
            (self.hovered, ctx.input(|i| i.pointer.hover_pos()))
        else {
            return;
        };
        let name = self.world.countries[country_index].name;
        egui::Area::new(egui::Id::new("country-tip"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pointer + vec2(14.0, 18.0))
            .interactable(false)
            .show(ctx, |ui| {
                tooltips::tooltip_body(ui, None, name);
            });
    }
}

fn same_view(a: MapView, b: MapView) -> bool {
    (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01 && (a.width - b.width).abs() < 0.01
}

/// Applies the optimistic config write for a settings chain step the moment
/// its command is sent. Only chain commands reach here.
fn optimistic_write_for_command(
    config: &mut VpnServiceConfig,
    field: SettingField,
    command: &Command,
) {
    match command {
        Command::SetEnableCustomDns(value) => config.custom_dns.enabled = *value,
        Command::SetCustomDns(servers) => config.custom_dns.dns_servers = servers.clone(),
        Command::SetMixnetTraffic(cfg) => config.mixnet_traffic = cfg.clone(),
        Command::GeoExclusionSetEnabled(value) => config.geo_exclusion.enabled = *value,
        Command::GeoExclusionSetListenPort(port) => config.geo_exclusion.listen_port = *port,
        Command::GeoExclusionSetCountries(countries) => {
            config.geo_exclusion.excluded_countries = countries.clone()
        }
        _ => {
            let _ = field;
        }
    }
}

/// Cheap session entropy for Refresh/region picks (legacy used `Math.random`).
pub(crate) fn random_fraction() -> f32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % 1_000_000) as f32 / 1_000_000.0
}

/// Friendly text for stable account-command error codes from the bridge.
/// Never echoes raw daemon details, so a recovery phrase cannot leak here.
fn friendly_account_error(code: &str) -> String {
    let lower = code.to_ascii_lowercase();
    if code == "offline" || lower.contains("service offline") || lower.contains("not reachable") {
        return "The VPN service is not reachable.".to_owned();
    }
    if lower.contains("timed out") {
        return "The VPN service did not respond. Try again.".to_owned();
    }
    match code {
        "account-invalid-mnemonic" | "account-invalid-secret" => {
            "That recovery phrase is not valid. Check the words and try again.".to_owned()
        }
        "account-rpc-failed" => "The VPN service is not reachable.".to_owned(),
        "existing-account" => "An account is already stored on this device.".to_owned(),
        "no-account-stored" => "No account is stored on this device yet.".to_owned(),
        "no-device-stored" => "No device is registered for this account yet.".to_owned(),
        "insufficient-funds" => "The account balance is insufficient.".to_owned(),
        "rate-limited" => "Too many requests. Try again in a moment.".to_owned(),
        _ => "Something went wrong.".to_owned(),
    }
}

pub(crate) fn friendly_error(command: &str, err: &str) -> String {
    let trimmed = err.trim();
    if trimmed.is_empty() {
        return format!("{command} failed.");
    }
    // Fixed bridge codes from the Wave 5 settings sanitization map to fixed
    // friendly text; raw daemon details are never echoed for these commands.
    match trimmed {
        crate::bridge::BRIDGE_TRANSPORT_DISABLED_CODE => {
            "This bridge transport is not available on this network.".to_owned()
        }
        crate::bridge::DNS_TOO_MANY_SERVERS_CODE => {
            "Custom DNS supports at most 5 servers.".to_owned()
        }
        crate::bridge::DNS_EMPTY_SERVER_NAME_CODE => {
            "DNS over TLS, HTTPS and QUIC needs a server name (SNI).".to_owned()
        }
        crate::bridge::SETTINGS_RPC_FAILED_CODE => format!("{command} failed."),
        _ => {
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("service offline")
                || lower.contains("not reachable")
                || lower.contains("transport")
            {
                return "The VPN service is not reachable.".to_owned();
            }
            if lower.contains("authentication") || lower.contains("auth denied") {
                return "The VPN service refused the connection.".to_owned();
            }
            format!("{command} failed: {trimmed}")
        }
    }
}

impl eframe::App for NymLiteApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Phase 5 hook: tray/menu actions, close-to-tray, quit handshake and
        // the startup error screen run before the normal UI.
        if crate::shell::before_update(self, ctx, _frame) {
            return;
        }

        let previous = self.updates.fetch_add(1, Ordering::Relaxed);
        if previous == 0 {
            println!(
                "[app] first update {:.0}ms after app::new",
                self.created.elapsed().as_secs_f64() * 1000.0
            );
        }
        if self.trace_updates && previous < 40 {
            println!(
                "[update] #{:<2} at {:.0}ms",
                previous + 1,
                self.created.elapsed().as_secs_f64() * 1000.0
            );
        }

        let dt = ctx.input(|i| i.stable_dt);
        if dt > 0.0 {
            let ms = dt * 1000.0;
            self.frame_ms = if previous <= 1 {
                ms
            } else {
                self.frame_ms * 0.9 + ms * 0.1
            };
        }

        let (now, frame_dt) = ctx.input(|i| (i.time, i.unstable_dt));

        self.pump_bridge();
        self.expire_stale_refresh();
        self.refresh_status();

        if self.bench.is_some() {
            self.run_bench(ctx, now, frame_dt * 1000.0);
            self.top_bar(ctx, now);
            self.bench_panel(ctx);
            if self.diagnostics {
                self.diagnostics_bar(ctx);
            }
            self.notice_toast(ctx);
            // Phase 5 hook (bench early return)
            crate::shell::after_update(self, ctx);
            return;
        }

        self.step_animation(now);

        // Legacy App.tsx replaces the whole shell with OnboardingScreen when
        // no account is stored (daemon reports `LoggedOut`).
        if matches!(self.account, Some(AccountControllerState::LoggedOut)) {
            crate::screens::onboarding::show(self, ctx, now);
            self.notice_toast(ctx);
            // Phase 5 hook (onboarding early return)
            crate::shell::after_update(self, ctx);
            return;
        }

        // Faster scrolling: egui's default wheel delta feels slow in the long
        // Settings page and the Locations rail. Amplify both the raw and
        // smoothed deltas once per frame (every ScrollArea reads them this
        // frame). Trackpad (point) deltas scale the same way; the Locations
        // map zoom reads MouseWheel events directly and is unaffected.
        ctx.input_mut(|i| {
            i.raw_scroll_delta *= 2.5;
            i.smooth_scroll_delta *= 2.5;
        });

        self.top_bar(ctx, now);
        match self.screen {
            Screen::Connect => crate::screens::connect::show(self, ctx, now),
            Screen::Locations => crate::screens::locations::show(self, ctx, now),
            Screen::Settings => crate::screens::settings::show(self, ctx, now),
        }
        if self.diagnostics {
            self.diagnostics_bar(ctx);
        }
        self.notice_toast(ctx);
        self.hover_tooltip(ctx);

        if self.anim.is_some() || self.animate_forever {
            ctx.request_repaint();
        } else if self.status.pulse
            || self.busy_connect
            || (self.refresh_busy && self.refresh_watchdog.is_some())
            || self.account_ui.onboarding.busy
            || self.locations_ui.applying
            || self.locations_ui.pending_apply.is_some()
        {
            // Pulsing status states and in-flight button spinners repaint
            // ~20 fps; settled states don't. The Connect timer schedules its
            // own 1 Hz tick only while connected and visible.
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        // Phase 5 hook
        crate::shell::after_update(self, ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Phase 5 hook: match the theme so the first painted frame and any
        // resize exposure never flash the default light clear color.
        theme::BG.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Phase 5 hook
        crate::shell::shutdown();
    }
}

fn base_mesh(world: &World) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(world.vertex_count);
    mesh.indices.reserve(world.triangle_count * 3);

    for country in &world.countries {
        let base = mesh.vertices.len() as u32;
        for ring in &country.rings {
            for _ in ring {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::ZERO,
                    uv: egui::epaint::WHITE_UV,
                    color: Color32::WHITE,
                });
            }
        }
        for triangle in &country.tris {
            mesh.add_triangle(base + triangle[0], base + triangle[1], base + triangle[2]);
        }
    }

    mesh
}

fn paint_grid(painter: &egui::Painter, view: &MapView, fit: MapFit, rect: Rect) {
    let stroke = Stroke::new(0.7_f32, theme::GRID);

    for lat in map::graticule_lats() {
        let y = map::lat_to_y(lat);
        painter.add(Shape::line_segment(
            [
                fit.to_screen(pos2(0.0, y), *view, rect),
                fit.to_screen(pos2(map::MAP_WIDTH, y), *view, rect),
            ],
            stroke,
        ));
    }

    for lon in map::graticule_lons() {
        let x = map::lon_to_x(lon as f32);
        painter.add(Shape::line_segment(
            [
                fit.to_screen(pos2(x, 0.0), *view, rect),
                fit.to_screen(pos2(x, map_height()), *view, rect),
            ],
            stroke,
        ));
    }
}

fn update_mesh(
    mesh: &mut egui::Mesh,
    world: &World,
    fit: MapFit,
    rect: Rect,
    view: MapView,
    hovered: Option<usize>,
    selected: Option<usize>,
) {
    let mut index = 0usize;
    for (country_index, country) in world.countries.iter().enumerate() {
        let color = if selected == Some(country_index) {
            theme::LAND_SELECTED
        } else if hovered == Some(country_index) {
            theme::LAND_HOVER
        } else {
            theme::LAND
        };
        for ring in &country.rings {
            for point in ring {
                let vertex = &mut mesh.vertices[index];
                vertex.pos = fit.to_screen(*point, view, rect);
                vertex.color = color;
                index += 1;
            }
        }
    }
    debug_assert_eq!(index, mesh.vertices.len());
}

fn paint_outlines(
    painter: &egui::Painter,
    world: &World,
    hovered: Option<usize>,
    selected: Option<usize>,
    view: &MapView,
    fit: MapFit,
    rect: Rect,
) {
    // Same stroke weight and dateline-seam skipping as the Locations
    // painter, so both screens render country borders identically.
    let base = Stroke::new(0.9_f32, theme::COUNTRY_STROKE);
    for country in &world.countries {
        for ring in &country.rings {
            for (a, b) in map::ring_visible_segments(ring) {
                painter.add(Shape::line_segment(
                    [fit.to_screen(a, *view, rect), fit.to_screen(b, *view, rect)],
                    base,
                ));
            }
        }
    }

    let highlights = [
        (hovered, Stroke::new(1.0_f32, theme::COUNTRY_STROKE_HOVER)),
        (
            selected,
            Stroke::new(1.2_f32, theme::COUNTRY_STROKE_SELECTED),
        ),
    ];

    for (country_index, stroke) in highlights {
        let Some(country_index) = country_index else {
            continue;
        };
        for ring in &world.countries[country_index].rings {
            for (a, b) in map::ring_visible_segments(ring) {
                painter.add(Shape::line_segment(
                    [fit.to_screen(a, *view, rect), fit.to_screen(b, *view, rect)],
                    stroke,
                ));
            }
        }
    }
}

/// Used by the placeholder Locations screen to frame a country selection.
pub fn view_for_country(app: &NymLiteApp) -> Option<MapView> {
    app.selected
        .map(|index| view_for_bbox(app.world.countries[index].bbox))
}

/// Convenience wrapper for the diagnostics bench path.
pub fn full_view() -> MapView {
    MapView::full()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc::Sender;

    use nym_vpn_lib_types::Location;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::bridge::{DaemonInfo, Outgoing, test_bridge_channels};

    fn gateway(id: &str, code: &str) -> Gateway {
        Gateway {
            identity_key: id.to_owned(),
            name: id.to_owned(),
            description: None,
            location: Some(Location {
                two_letter_iso_country_code: code.to_owned(),
                latitude: 0.0,
                longitude: 0.0,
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

    pub(crate) fn test_app(
        config: VpnServiceConfig,
    ) -> (NymLiteApp, UnboundedReceiver<Outgoing>, Sender<BridgeEvent>) {
        let (bridge, commands, events) = test_bridge_channels();
        let world = World::load();
        let mesh = base_mesh(&world);
        let app = NymLiteApp {
            world,
            mesh,
            flags: None,
            view: MapView::full(),
            connect_view: None,
            connect_route_key: None,
            anim: None,
            hovered: None,
            selected: None,
            frame_ms: 0.0,
            updates: Arc::new(AtomicU64::new(0)),
            created: Instant::now(),
            trace_updates: false,
            animate_forever: false,
            bench: None,
            diagnostics: false,
            screen: Screen::Connect,
            locations_hop: Hop::Exit,
            locations_ui: Default::default(),
            bridge: Some(bridge),
            trace: false,
            daemon: Some(DaemonState::Ok(DaemonInfo {
                version: "2026.18.1".to_owned(),
                network: "mainnet".to_owned(),
                git_commit: "test".to_owned(),
            })),
            tunnel: None,
            config: Some(Box::new(config)),
            config_revision: 0, // Phase 3 hook
            account: None,
            status: status::status_info(None, None, None),
            last_status: None,
            tunnel_error: None,
            busy_connect: false,
            connecting_since_ms: None,
            connecting_stage: None,
            connecting_stage_since_ms: None,
            connecting_retry_attempt: 0,
            connect_watchdog_fired: false,
            connect_auto_reconnect: false,
            disconnect_requested: false,
            was_connected: false,
            drop_reconnect_attempts: 0,
            drop_reconnect_at_ms: None,
            daemon_install_state: DaemonInstallState::Idle,
            daemon_install_rx: None,
            daemon_service_checked_at: None,
            daemon_service_present: None,
            pending_connect: None,
            pending_disconnect: None,
            pending_reconnect: None,
            pending_mode: None,
            authoritative_two_hop: None,
            refresh_busy: false,
            pending_refresh: None,
            refresh_wait: None,
            refresh_watchdog: None,
            exit_history: HashMap::new(),
            exit_history_persist: false,
            exit_class_persist: false,
            reset_used_on_refresh: false,
            reset_used_persist: false,
            exit_class_pref: ExitClass::Any,
            gateways: HashMap::new(),
            gateways_loading: HashSet::new(),
            gateways_error: HashMap::new(),
            gateways_fetched_at: HashMap::new(),
            pending_gateways: HashMap::new(),
            recent: None,
            pending_recent: None,
            socks5_status: None,
            pending_socks5_status: None,
            socks5_status_retry_after: None,
            pending_socks5_action: None,
            socks5_desired: None,
            pending_stats_seed_reset: None,
            account_ui: AccountBookkeeping::default(),
            notice: None,
        };
        (app, commands, events)
    }

    #[test]
    fn notice_expires_after_five_seconds_for_all_kinds() {
        for kind in [NoticeKind::Info, NoticeKind::Warn, NoticeKind::Danger] {
            let notice = Notice {
                kind,
                text: "x".to_owned(),
                expires_at_ms: 6_000,
            };
            assert!(!notice_expired(&notice, 5_999));
            assert!(notice_expired(&notice, 6_000));
            assert!(notice_expired(&notice, 6_001));
        }
        assert_eq!(NOTICE_TTL_MS, 5_000);
    }

    #[test]
    fn stale_gateway_result_clears_refresh_wait_after_mode_switch() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.refresh_exit();
        assert!(app.refresh_busy);
        assert_eq!(app.refresh_wait, Some(GatewayType::Wg));
        assert!(app.refresh_watchdog.is_some());
        let list = commands.try_recv().expect("ListGateways(Wg) queued");
        assert!(matches!(
            list.command,
            Command::ListGateways(GatewayType::Wg)
        ));

        // Switch to Mixnet while Wg gateways are still loading; the optimistic
        // config now points at MixnetExit.
        app.set_mode(VpnMode::Mixnet);
        assert!(!app.config.as_ref().unwrap().enable_two_hop);
        while commands.try_recv().is_ok() {}

        app.handle_command_result(
            list.id,
            "Load gateways",
            Ok(CommandOutput::Gateways {
                gw_type: GatewayType::Wg,
                gateways: vec![gateway("wg1", "DE")],
            }),
        );

        assert!(
            !app.refresh_busy,
            "stale gateway result must clear pending refresh"
        );
        assert!(app.refresh_wait.is_none());
        assert!(app.refresh_watchdog.is_none());
        assert_eq!(app.gateways_for(GatewayType::Wg).len(), 1);
    }

    #[test]
    fn stale_gateway_list_is_refetched_after_ttl() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.gateways
            .insert(GatewayType::Wg, vec![gateway("wg1", "DE")]);
        app.gateways_fetched_at.insert(
            GatewayType::Wg,
            NymLiteApp::now_ms() - GATEWAY_LIST_TTL_MS - 1,
        );
        app.ensure_gateways_for_mode(VpnMode::Wg);
        let list = commands.try_recv().expect("stale list must refetch");
        assert!(matches!(
            list.command,
            Command::ListGateways(GatewayType::Wg)
        ));
        // Fresh stamp: no refetch queued.
        app.gateways_loading.clear();
        app.gateways_fetched_at
            .insert(GatewayType::Wg, NymLiteApp::now_ms());
        app.ensure_gateways_for_mode(VpnMode::Wg);
        assert!(commands.try_recv().is_err(), "fresh list must not refetch");
    }

    #[test]
    fn refresh_watchdog_clears_stuck_busy_state() {
        let (mut app, _commands, _events) = test_app(VpnServiceConfig::default());
        app.refresh_exit();
        assert!(app.refresh_busy);
        assert_eq!(app.refresh_wait, Some(GatewayType::Wg));

        app.refresh_watchdog = Some(Instant::now() - REFRESH_WATCHDOG - Duration::from_millis(1));
        app.expire_stale_refresh();

        assert!(!app.refresh_busy, "watchdog must end refresh_busy");
        assert!(app.refresh_wait.is_none());
        assert!(app.refresh_watchdog.is_none());
        assert!(app.notice.is_some());
    }

    #[test]
    fn config_event_cancels_refresh_gateway_wait() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());
        app.refresh_exit();
        assert!(app.refresh_busy);

        let mut config = VpnServiceConfig::default();
        config.enable_two_hop = false;
        events.send(BridgeEvent::Config(Box::new(config))).unwrap();
        app.pump_bridge();

        assert!(!app.refresh_busy);
        assert!(app.refresh_wait.is_none());
        assert!(app.refresh_watchdog.is_none());
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|n| n.text.contains("Refresh cancelled")),
            "mode-change cancel must not be silent"
        );
    }

    #[test]
    fn same_mode_config_event_keeps_refresh_gateway_wait() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());
        app.refresh_exit();
        assert_eq!(app.refresh_wait, Some(GatewayType::Wg));

        // Same-mode (WireGuard) config event: the wait survives.
        events
            .send(BridgeEvent::Config(Box::new(VpnServiceConfig::default())))
            .unwrap();
        app.pump_bridge();

        assert!(app.refresh_busy);
        assert_eq!(app.refresh_wait, Some(GatewayType::Wg));
        assert!(app.refresh_watchdog.is_some());
    }

    #[test]
    fn refresh_without_config_shows_notice() {
        let (mut app, _commands, _events) = test_app(VpnServiceConfig::default());
        app.config = None;
        app.refresh_exit();
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|n| n.text.contains("not reachable")),
            "refresh with no config must not silently do nothing"
        );
    }

    #[test]
    fn reset_used_on_refresh_clears_history_on_success() {
        let mut config = VpnServiceConfig::default();
        config.exit_point = ExitPoint::Country {
            two_letter_iso_country_code: "DE".to_owned(),
        };
        let (mut app, mut commands, _events) = test_app(config);
        app.gateways.insert(
            GatewayType::Wg,
            vec![
                gateway("us1", "US"),
                gateway("fr1", "FR"),
                gateway("de1", "DE"),
            ],
        );
        let now = NymLiteApp::now_ms();
        app.exit_history.insert("us".to_owned(), now);
        app.exit_history.insert("fr".to_owned(), now);
        app.reset_used_on_refresh = true;

        app.refresh_exit();
        let class_req = commands.try_recv().expect("SetExitClass queued");
        let exit_req = commands.try_recv().expect("SetExitPoint queued");
        assert!(matches!(class_req.command, Command::SetExitClass(_)));
        let picked = match &exit_req.command {
            Command::SetExitPoint(ExitPoint::Country {
                two_letter_iso_country_code,
            }) => two_letter_iso_country_code.clone(),
            other => panic!("unexpected command {other:?}"),
        };
        assert!(picked == "US" || picked == "FR", "picked {picked}");

        app.handle_command_result(class_req.id, "Set exit class", Ok(CommandOutput::Unit));
        app.handle_command_result(exit_req.id, "Set exit", Ok(CommandOutput::Unit));

        assert_eq!(
            app.exit_history.len(),
            1,
            "history cleared then re-recorded"
        );
        assert!(app.exit_history.contains_key(&picked.to_ascii_lowercase()));
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|n| n.text.contains("for your next connection")),
            "disconnected refresh notice must say when it applies"
        );
    }

    #[test]
    fn closed_bridge_channel_surfaces_down_and_retry() {
        let (mut app, commands, events) = test_app(VpnServiceConfig::default());
        app.pump_bridge();
        assert!(matches!(app.daemon, Some(DaemonState::Ok(_))));

        app.busy_connect = true;
        app.refresh_busy = true;
        app.refresh_wait = Some(GatewayType::Wg);
        app.refresh_watchdog = Some(Instant::now());

        drop(commands);
        drop(events);
        app.pump_bridge();
        app.refresh_status();

        assert!(matches!(app.daemon, Some(DaemonState::Down(_))));
        assert!(
            app.retry_available(),
            "Retry must be offered when bridge dies"
        );
        assert_eq!(app.status.label, "Service offline");
        assert!(!app.status.pulse);
        assert!(!app.busy_connect);
        assert!(!app.refresh_busy);
        assert!(app.refresh_wait.is_none());
        assert!(app.refresh_watchdog.is_none());
        assert!(!app.bridge.as_ref().unwrap().is_alive());
    }

    #[test]
    fn overlapping_set_mode_is_ignored_and_failure_restores_mode() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.set_mode(VpnMode::Mixnet);
        let request = commands.try_recv().expect("SetMode queued");
        assert_eq!(request.id, 1);
        assert!(matches!(
            request.command,
            Command::SetMode(TunnelType::Mixnet)
        ));
        assert!(!app.config.as_ref().unwrap().enable_two_hop);
        assert!(app.pending_mode.is_some());

        // Overlapping click must be ignored while the first SetMode is in flight.
        app.set_mode(VpnMode::Wg);
        let mut second_set_mode = false;
        while let Ok(outgoing) = commands.try_recv() {
            if matches!(outgoing.command, Command::SetMode(_)) {
                second_set_mode = true;
            }
        }
        assert!(!second_set_mode, "overlapping SetMode must not be queued");
        assert!(!app.config.as_ref().unwrap().enable_two_hop);

        app.handle_command_result(request.id, "Change mode", Err("boom".to_owned()));
        assert!(
            app.config.as_ref().unwrap().enable_two_hop,
            "failed mode change restores WG"
        );
        assert!(app.pending_mode.is_none());
    }

    #[test]
    fn mode_rollback_prefers_authoritative_config_event() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.set_mode(VpnMode::Mixnet);
        let request = commands.try_recv().expect("SetMode queued");

        // Daemon reports Mixnet authoritatively while the request is pending.
        let mut server_config = VpnServiceConfig::default();
        server_config.enable_two_hop = false;
        events
            .send(BridgeEvent::Config(Box::new(server_config)))
            .unwrap();
        app.pump_bridge();
        assert!(!app.config.as_ref().unwrap().enable_two_hop);

        // A stale failure must not roll back to the pre-flight WG value.
        app.handle_command_result(request.id, "Change mode", Err("late failure".to_owned()));
        assert!(!app.config.as_ref().unwrap().enable_two_hop);
        assert!(app.pending_mode.is_none());
    }

    #[test]
    fn lockdown_and_auto_connect_toggles_drive_daemon_with_rollback() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        assert!(!app.config.as_ref().unwrap().lockdown_mode);
        assert!(!app.config.as_ref().unwrap().auto_connect);

        app.set_lockdown_mode(true);
        let lockdown = commands.try_recv().expect("SetLockdownMode queued");
        assert!(matches!(lockdown.command, Command::SetLockdownMode(true)));
        assert!(app.config.as_ref().unwrap().lockdown_mode);

        app.set_auto_connect(true);
        let auto = commands.try_recv().expect("SetAutoConnect queued");
        assert!(matches!(auto.command, Command::SetAutoConnect(true)));
        assert!(app.config.as_ref().unwrap().auto_connect);

        // Failed RPCs roll the optimistic values back and surface a notice.
        app.handle_command_result(lockdown.id, "Set lockdown", Err("boom".to_owned()));
        assert!(!app.config.as_ref().unwrap().lockdown_mode);
        assert!(app.notice.is_some());
        app.handle_command_result(auto.id, "Set auto-connect", Err("boom".to_owned()));
        assert!(!app.config.as_ref().unwrap().auto_connect);

        // Successful RPCs keep the new values.
        app.set_lockdown_mode(true);
        let lockdown = commands.try_recv().expect("SetLockdownMode queued");
        app.handle_command_result(lockdown.id, "Set lockdown", Ok(CommandOutput::Unit));
        assert!(app.config.as_ref().unwrap().lockdown_mode);
        app.set_auto_connect(true);
        let auto = commands.try_recv().expect("SetAutoConnect queued");
        app.handle_command_result(auto.id, "Set auto-connect", Ok(CommandOutput::Unit));
        assert!(app.config.as_ref().unwrap().auto_connect);
    }

    #[test]
    fn ipv6_toggle_inverts_daemon_disable_flag() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.set_disable_ipv6(true);
        let request = commands.try_recv().expect("SetDisableIpv6 queued");
        assert!(matches!(request.command, Command::SetDisableIpv6(true)));
        assert!(app.config.as_ref().unwrap().disable_ipv6);
        app.handle_command_result(request.id, "Set IPv6", Ok(CommandOutput::Unit));
        assert!(app.config.as_ref().unwrap().disable_ipv6);
    }

    #[test]
    fn connection_settings_drive_expected_commands_and_rollback() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());

        app.set_allow_lan(true);
        let allow = commands.try_recv().expect("SetAllowLan queued");
        assert!(matches!(allow.command, Command::SetAllowLan(true)));
        app.set_ad_blocking(true);
        let ad_block = commands.try_recv().expect("SetEnableAdBlocking queued");
        assert!(matches!(
            ad_block.command,
            Command::SetEnableAdBlocking(true)
        ));
        app.set_conflict_detection(false);
        let conflict = commands
            .try_recv()
            .expect("SetEnableConflictDetection queued");
        assert!(matches!(
            conflict.command,
            Command::SetEnableConflictDetection(false)
        ));
        app.set_bridge_mode(BridgeMode::Auto);
        let bridge = commands.try_recv().expect("SetBridgeMode queued");
        assert!(matches!(
            bridge.command,
            Command::SetBridgeMode(BridgeMode::Auto)
        ));
        app.select_exit_class(ExitClass::Residential);
        let exit_class = commands.try_recv().expect("SetExitClass queued");
        assert!(matches!(
            exit_class.command,
            Command::SetExitClass(ExitClass::Residential)
        ));

        // Optimistic updates.
        let config = app.config.as_ref().unwrap();
        assert!(config.allow_lan);
        assert!(config.enable_ad_blocking);
        assert!(!config.enable_conflict_detection);
        assert!(config.bridge_mode == BridgeMode::Auto);
        assert!(config.residential_exit);
        assert!(!config.datacenter_exit);
        assert_eq!(app.exit_class_pref, ExitClass::Residential);

        // Failed RPCs restore the previous values.
        app.handle_command_result(allow.id, "Set LAN access", Err("boom".to_owned()));
        app.handle_command_result(ad_block.id, "Set ad blocking", Err("boom".to_owned()));
        app.handle_command_result(
            conflict.id,
            "Set conflict detection",
            Err("boom".to_owned()),
        );
        app.handle_command_result(bridge.id, "Set bridge mode", Err("boom".to_owned()));
        app.handle_command_result(exit_class.id, "Set exit class", Err("boom".to_owned()));
        let config = app.config.as_ref().unwrap();
        assert!(!config.allow_lan);
        assert!(!config.enable_ad_blocking);
        assert!(config.enable_conflict_detection);
        assert!(config.bridge_mode == BridgeMode::Off);
        assert!(!config.residential_exit);
        assert_eq!(app.exit_class_pref, ExitClass::Any);
    }

    #[test]
    fn friendly_account_error_never_echoes_raw_details() {
        assert_eq!(
            friendly_account_error("account-invalid-mnemonic"),
            "That recovery phrase is not valid. Check the words and try again."
        );
        assert_eq!(
            friendly_account_error("offline"),
            "The VPN service is not reachable."
        );
        assert_eq!(
            friendly_account_error("account-rpc-failed"),
            "The VPN service is not reachable."
        );
        assert_eq!(
            friendly_account_error("Service offline"),
            "The VPN service is not reachable."
        );
        assert_eq!(
            friendly_account_error("add account timed out"),
            "The VPN service did not respond. Try again."
        );
        let raw = "Invalid mnemonic: dummy phrase alpha beta";
        let mapped = friendly_account_error(raw);
        assert_eq!(mapped, "Something went wrong.");
        assert!(!mapped.contains("dummy"));
    }

    #[test]
    fn onboarding_submit_queues_phrase_and_clears_ui_buffer() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.account = Some(AccountControllerState::LoggedOut);
        app.account_ui
            .onboarding
            .input
            .as_mut_string()
            .push_str("  dummy  recovery\tphrase ");
        app.submit_onboarding();

        let request = commands.try_recv().expect("AddAccount queued");
        assert_eq!(request.command.label(), "Add account");
        assert!(matches!(&request.command, Command::AddAccount(_)));
        assert!(app.account_ui.onboarding.busy);
        assert!(app.account_ui.onboarding.pending == Some(request.id));
        assert!(
            app.account_ui.onboarding.input.as_mut_string().is_empty(),
            "recovery phrase must be cleared from the editor after queueing"
        );

        // Invalid mnemonic errors are mapped to friendly text and never echo
        // the phrase or raw daemon detail.
        app.handle_command_result(
            request.id,
            "Add account",
            Err("account-invalid-mnemonic".to_owned()),
        );
        assert!(!app.account_ui.onboarding.busy);
        assert_eq!(
            app.account_ui.onboarding.error.as_deref(),
            Some("That recovery phrase is not valid. Check the words and try again.")
        );
        assert!(
            !app.account_ui
                .onboarding
                .error
                .as_deref()
                .unwrap()
                .contains("dummy")
        );
    }

    #[test]
    fn add_account_error_after_daemon_down_routes_to_onboarding_not_toast() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.account = Some(AccountControllerState::LoggedOut);
        app.account_ui
            .onboarding
            .input
            .as_mut_string()
            .push_str("dummy recovery phrase for ordering test");
        app.submit_onboarding();
        let request = commands.try_recv().expect("AddAccount queued");

        // The Daemon(Down) event can clear pending bookkeeping before the
        // offline rejection result for the queued Add account arrives.
        events
            .send(BridgeEvent::Daemon(DaemonState::Down(
                "daemon went down".to_owned(),
            )))
            .unwrap();
        app.pump_bridge();
        assert!(app.account_ui.onboarding.pending.is_none());
        assert!(!app.account_ui.onboarding.busy);

        events
            .send(BridgeEvent::CommandResult {
                id: request.id,
                command: "Add account",
                result: Err("Service offline".to_owned()),
            })
            .unwrap();
        app.pump_bridge();
        assert_eq!(
            app.account_ui.onboarding.error.as_deref(),
            Some("The VPN service is not reachable.")
        );
        assert!(
            app.notice.is_none(),
            "Add account errors must not become generic toasts"
        );

        // Even a synthetic raw error carrying a phrase is sanitized to the
        // fixed fallback code before tracing/handling, so only friendly text
        // reaches the UI.
        let raw = "raw store_account error with dummy recovery phrase".to_owned();
        events
            .send(BridgeEvent::CommandResult {
                id: request.id + 100,
                command: "Add account",
                result: Err(raw),
            })
            .unwrap();
        app.pump_bridge();
        assert_eq!(
            app.account_ui.onboarding.error.as_deref(),
            Some("The VPN service is not reachable.")
        );
        assert!(
            !app.account_ui
                .onboarding
                .error
                .as_deref()
                .unwrap()
                .contains("dummy")
        );
        assert!(app.notice.is_none());
    }

    #[test]
    fn pump_bridge_keeps_known_account_error_codes_for_onboarding() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());

        events
            .send(BridgeEvent::CommandResult {
                id: 77,
                command: "Add account",
                result: Err("account-invalid-mnemonic".to_owned()),
            })
            .unwrap();
        app.pump_bridge();
        assert_eq!(
            app.account_ui.onboarding.error.as_deref(),
            Some("That recovery phrase is not valid. Check the words and try again.")
        );

        events
            .send(BridgeEvent::CommandResult {
                id: 78,
                command: "Add account",
                result: Err("existing-account".to_owned()),
            })
            .unwrap();
        app.pump_bridge();
        assert_eq!(
            app.account_ui.onboarding.error.as_deref(),
            Some("An account is already stored on this device.")
        );
        assert!(app.notice.is_none());
    }

    #[test]
    fn bridge_reset_clears_transient_account_and_onboarding_state() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());
        app.account_ui.settings_ui.confirm_forget = true;
        app.account_ui.onboarding.busy = true;
        app.account_ui.onboarding.pending = Some(42);
        app.account_ui.onboarding.error = Some("previous error".to_owned());

        events
            .send(BridgeEvent::Daemon(DaemonState::Down(
                "daemon went down".to_owned(),
            )))
            .unwrap();
        app.pump_bridge();

        assert!(!app.account_ui.settings_ui.confirm_forget);
        assert!(!app.account_ui.onboarding.busy);
        assert!(app.account_ui.onboarding.pending.is_none());
        assert!(app.account_ui.onboarding.error.is_none());
    }

    #[test]
    fn ensure_account_details_tracks_queued_requests_and_clears_on_failure() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.ensure_account_details();
        assert!(app.account_ui.account_details_requested);
        let state = commands.try_recv().expect("GetAccountState queued");
        assert!(matches!(state.command, Command::GetAccountState));
        let id_req = commands.try_recv().expect("GetAccountId queued");
        assert!(matches!(id_req.command, Command::GetAccountId));
        let summary = commands.try_recv().expect("GetAccountSummary queued");
        assert!(matches!(summary.command, Command::GetAccountSummary));
        assert!(commands.try_recv().is_err());

        // A failed detail RPC clears the guard so the caller can retry.
        app.handle_command_result(id_req.id, "Load account ID", Err("boom".to_owned()));
        assert!(!app.account_ui.account_details_requested);
        app.ensure_account_details();
        let retry = commands.try_recv().expect("GetAccountId retried");
        assert!(matches!(retry.command, Command::GetAccountId));
        assert!(commands.try_recv().is_err());
        assert!(app.account_ui.account_details_requested);

        // Nothing is queued (and the guard stays false) while offline.
        app.daemon = Some(DaemonState::Down("offline".to_owned()));
        let _ = app.account_ui.reset_pending();
        app.ensure_account_details();
        assert!(!app.account_ui.account_details_requested);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn config_events_preserve_saved_exit_class_while_explicit_or_transitioning() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;

        let mut explicit = VpnServiceConfig::default();
        explicit.exit_point = ExitPoint::Random;
        explicit.residential_exit = false;
        explicit.datacenter_exit = false;
        events
            .send(BridgeEvent::Config(Box::new(explicit.clone())))
            .unwrap();
        app.pump_bridge();
        assert_eq!(
            app.exit_class_pref,
            ExitClass::Residential,
            "random/pinned config events must preserve the saved pref"
        );

        // Returning from an explicit exit to a filtered one must not clobber
        // the saved pref with intermediate transient class flags.
        let mut automatic = VpnServiceConfig::default();
        automatic.exit_point = ExitPoint::Auto {
            exclude_entry_point_country: false,
            exclude_user_country: false,
        };
        automatic.residential_exit = false;
        automatic.datacenter_exit = false;
        events
            .send(BridgeEvent::Config(Box::new(automatic)))
            .unwrap();
        app.pump_bridge();
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
    }

    #[test]
    fn select_exit_class_delegates_browse_only_for_pinned_and_random() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Any;

        app.config.as_mut().unwrap().exit_point = ExitPoint::Random;
        app.select_exit_class(ExitClass::Residential);
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(app.locations_ui.pending_class.is_none());
        assert!(
            commands.try_recv().is_err(),
            "random exit must be browse-only"
        );

        let valid = "11111111111111111111111111111111";
        app.config.as_mut().unwrap().exit_point = ExitPoint::Gateway {
            identity: nym_vpn_lib_types::NodeIdentity::from_base58_string(valid).unwrap(),
        };
        app.select_exit_class(ExitClass::Datacenter);
        assert_eq!(app.exit_class_pref, ExitClass::Datacenter);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.locations_ui.pending_class.is_none());
        assert!(
            commands.try_recv().is_err(),
            "pinned exit must be browse-only"
        );
    }

    #[test]
    fn config_event_tracks_pending_class_change_without_clobbering_pref() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Any;
        app.select_exit_class(ExitClass::Residential);
        let request = commands.try_recv().expect("SetExitClass queued");
        let pending_id = app.locations_ui.pending_class.as_ref().unwrap().id;
        assert_eq!(pending_id, request.id);

        let mut incoming = VpnServiceConfig::default();
        incoming.exit_point = ExitPoint::Auto {
            exclude_entry_point_country: false,
            exclude_user_country: false,
        };
        incoming.residential_exit = false;
        incoming.datacenter_exit = true;
        events
            .send(BridgeEvent::Config(Box::new(incoming)))
            .unwrap();
        app.pump_bridge();

        assert_eq!(
            app.exit_class_pref,
            ExitClass::Residential,
            "pending class change must keep the optimistic pref across a Config event"
        );
        assert!(app.config.as_ref().unwrap().datacenter_exit);
        assert_eq!(
            app.locations_ui.pending_class.as_ref().unwrap().id,
            pending_id
        );

        app.handle_command_result(pending_id, "Set exit class", Ok(CommandOutput::Unit));
        assert!(app.locations_ui.pending_class.is_none());
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
    }

    #[test]
    fn reset_bridge_pending_restores_settings_pending_class_state() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;
        app.select_exit_class(ExitClass::Datacenter);
        let _request = commands.try_recv().expect("SetExitClass queued");
        assert_eq!(app.exit_class_pref, ExitClass::Datacenter);
        assert!(app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.locations_ui.pending_class.is_some());

        events
            .send(BridgeEvent::Daemon(DaemonState::Down(
                "daemon went down".to_owned(),
            )))
            .unwrap();
        app.pump_bridge();

        assert!(app.locations_ui.pending_class.is_none());
        assert_eq!(
            app.exit_class_pref,
            ExitClass::Residential,
            "bridge reset must restore the saved pref, not flags-derived Any"
        );
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
    }

    #[test]
    fn bridge_death_rolls_back_unconfirmed_single_setting() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.set_allow_lan(true);
        let _outgoing = commands.try_recv().expect("setting command queued");
        assert!(app.config.as_ref().unwrap().allow_lan, "optimistic on");

        events
            .send(BridgeEvent::Daemon(DaemonState::Down(
                "daemon went down".to_owned(),
            )))
            .unwrap();
        app.pump_bridge();

        assert!(
            !app.config.as_ref().unwrap().allow_lan,
            "bridge death must roll back the unconfirmed optimistic value"
        );
    }

    #[test]
    fn stale_setting_failure_does_not_overwrite_newer_config() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.set_allow_lan(true);
        let outgoing = commands.try_recv().expect("setting command queued");
        assert!(app.config.as_ref().unwrap().allow_lan);

        // Authoritative config arrives mid-RPC confirming allow_lan=true.
        let mut authoritative = VpnServiceConfig::default();
        authoritative.allow_lan = true;
        events
            .send(BridgeEvent::Config(Box::new(authoritative)))
            .unwrap();
        app.pump_bridge();

        app.handle_command_result(
            outgoing.id,
            "Set LAN access",
            Err("late failure".to_owned()),
        );
        assert!(
            app.config.as_ref().unwrap().allow_lan,
            "stale rollback must not overwrite the newer daemon config"
        );
    }

    #[test]
    fn superseded_setting_failure_rolls_back_to_original_value() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.set_allow_lan(true);
        let _first = commands.try_recv().expect("first toggle queued");
        app.set_allow_lan(false);
        let second = commands.try_recv().expect("second toggle queued");
        assert!(!app.config.as_ref().unwrap().allow_lan);

        app.handle_command_result(second.id, "Set LAN access", Err("boom".to_owned()));
        assert!(
            !app.config.as_ref().unwrap().allow_lan,
            "rollback targets the original value, not the intermediate one"
        );
    }

    #[test]
    fn config_event_with_automatic_exit_updates_exit_class_pref() {
        let (mut app, _commands, events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Any;

        let mut automatic = VpnServiceConfig::default();
        automatic.exit_point = ExitPoint::Auto {
            exclude_entry_point_country: false,
            exclude_user_country: false,
        };
        automatic.residential_exit = true;
        automatic.datacenter_exit = false;
        events
            .send(BridgeEvent::Config(Box::new(automatic)))
            .unwrap();
        app.pump_bridge();
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
    }

    #[test]
    fn wave5_bool_settings_drive_daemon_and_rollback() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());

        // Two-hop defaults to on: turning it off must reach the daemon.
        app.set_two_hop(false);
        app.set_netstack(true);
        // Independence defaults to active: turning it off must reach the daemon.
        app.set_gateway_independence(false);
        app.set_network_stats_allow_disconnected(true);
        app.set_split_tunnel_enabled(true);
        app.set_transport_preference(Some(BridgeTransport::Tls));
        app.set_fronting_mode(FrontingMode::Always);

        for label in [
            "Set two-hop",
            "Set netstack",
            "Set gateway independence",
            "Set statistics when disconnected",
            "Set split tunneling",
            "Set bridge transport",
            "Set fronting",
        ] {
            let outgoing = commands.try_recv().expect("setting command queued");
            assert_eq!(outgoing.command.label(), label, "unexpected command");
            app.handle_command_result(outgoing.id, label, Ok(CommandOutput::Unit));
        }

        let config = app.config.as_ref().unwrap();
        assert!(!config.enable_two_hop);
        assert!(config.netstack);
        assert!(!config.gateway_independence.active());
        assert!(config.network_stats.allow_disconnected);
        assert!(config.split_tunnel.enabled);
        assert_eq!(config.transport_preference, Some(BridgeTransport::Tls));
        assert_eq!(config.fronting_mode, FrontingMode::Always);

        // Failure rolls the last change back.
        let id = {
            app.set_transport_preference(None);
            let outgoing = commands.try_recv().expect("rollback target queued");
            outgoing.id
        };
        app.handle_command_result(
            id,
            "Set bridge transport",
            Err(crate::bridge::BRIDGE_TRANSPORT_DISABLED_CODE.to_owned()),
        );
        assert_eq!(
            app.config.as_ref().unwrap().transport_preference,
            Some(BridgeTransport::Tls)
        );
    }

    #[test]
    fn split_tunnel_add_remove_apply_immediately() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());

        // Start with one app configured.
        let mut config = VpnServiceConfig::default();
        config.split_tunnel.enabled = true;
        config
            .split_tunnel
            .apps
            .push(nym_vpn_lib_types::SplitApp::new("C:\\keep.exe".to_owned()));
        events_replay_config(&mut app, config);
        // apply_config pre-loads gateways for the mode; drain that traffic.
        while commands.try_recv().is_ok() {}

        // Add: one RPC, optimistic write lands immediately, no Clear.
        app.add_split_tunnel_app("C:\\add.exe".to_owned());
        let add = commands.try_recv().expect("SplitTunnelAddApp queued");
        assert!(
            matches!(add.command, Command::SplitTunnelAddApp(ref path) if path == "C:\\add.exe")
        );
        assert_eq!(
            app.config
                .as_ref()
                .unwrap()
                .split_tunnel
                .apps
                .iter()
                .map(|a| a.path.clone())
                .collect::<Vec<_>>(),
            vec!["C:\\keep.exe".to_owned(), "C:\\add.exe".to_owned()]
        );
        assert!(app.split_tunnel_apps_busy());

        // Failure rolls back to the previous list.
        app.handle_command_result(
            add.id,
            "Add split tunnel app",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );
        assert_eq!(
            app.config
                .as_ref()
                .unwrap()
                .split_tunnel
                .apps
                .iter()
                .map(|a| a.path.clone())
                .collect::<Vec<_>>(),
            vec!["C:\\keep.exe".to_owned()]
        );
        assert!(!app.split_tunnel_apps_busy());

        // Duplicate add is a no-op (no RPC).
        app.add_split_tunnel_app("C:\\keep.exe".to_owned());
        assert!(commands.try_recv().is_err());

        // Remove: one RPC, optimistic retain, success keeps it removed.
        app.remove_split_tunnel_app("C:\\keep.exe".to_owned());
        let remove = commands.try_recv().expect("SplitTunnelRemoveApp queued");
        assert!(
            matches!(remove.command, Command::SplitTunnelRemoveApp(ref path) if path == "C:\\keep.exe")
        );
        assert!(app.config.as_ref().unwrap().split_tunnel.apps.is_empty());
        app.handle_command_result(
            remove.id,
            "Remove split tunnel app",
            Ok(CommandOutput::Unit),
        );
        assert!(app.config.as_ref().unwrap().split_tunnel.apps.is_empty());
        assert!(!app.split_tunnel_apps_busy());
    }

    #[test]
    fn custom_dns_chain_applies_enable_then_servers() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let servers = vec![DnsServer::Plain {
            address: "1.1.1.1".parse().unwrap(),
            port: Some(53),
            ip_proto: nym_vpn_lib_types::PlainDnsProtocol::Udp,
        }];
        app.apply_custom_dns(CustomDnsSettings {
            enabled: true,
            dns_servers: servers.clone(),
        });
        let enable = commands.try_recv().expect("SetEnableCustomDns queued");
        assert!(matches!(enable.command, Command::SetEnableCustomDns(true)));
        assert!(app.config.as_ref().unwrap().custom_dns.enabled);
        app.handle_command_result(enable.id, "Set custom DNS", Ok(CommandOutput::Unit));
        let set = commands.try_recv().expect("SetCustomDns queued");
        assert!(matches!(set.command, Command::SetCustomDns(ref got) if got == &servers));
        assert_eq!(app.config.as_ref().unwrap().custom_dns.dns_servers, servers);
        app.handle_command_result(set.id, "Set DNS servers", Ok(CommandOutput::Unit));
        assert!(app.account_ui.pending_chain.is_none());
    }

    fn connected_tunnel() -> TunnelState {
        let node = || nym_vpn_lib_types::WireguardNode {
            endpoint: "1.2.3.4:51820".parse().unwrap(),
            public_key: "x".to_owned(),
            private_ipv4: "10.0.0.2".parse().unwrap(),
            private_ipv6: None,
        };
        TunnelState::Connected {
            connection_data: nym_vpn_lib_types::ConnectionData {
                entry_gateway: nym_vpn_lib_types::GatewayLightInfo::new(
                    "entry1".to_owned(),
                    Some("JP".to_owned()),
                ),
                exit_gateway: nym_vpn_lib_types::GatewayLightInfo::new(
                    "exit1".to_owned(),
                    Some("KR".to_owned()),
                ),
                connected_at: time::OffsetDateTime::now_utc(),
                tunnel: nym_vpn_lib_types::TunnelConnectionData::Wireguard(
                    nym_vpn_lib_types::WireguardConnectionData {
                        entry_bridge_addr: None,
                        entry: node(),
                        exit: node(),
                    },
                ),
            },
        }
    }

    #[test]
    fn manual_disconnect_is_not_resurrected_as_unexpected_drop() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.tunnel = Some(connected_tunnel());
        app.track_connecting();
        assert!(app.was_connected);

        app.disconnect();
        let disc = commands.try_recv().expect("Disconnect queued");
        assert!(matches!(disc.command, Command::Disconnect));
        assert!(app.disconnect_requested);

        // Daemon still reports Connected for a few frames while the
        // disconnect is in flight: the intent must survive them.
        app.track_connecting();
        app.track_connecting();
        assert!(
            app.disconnect_requested,
            "intent cleared by Connected frames"
        );
        assert!(!app.was_connected);

        // The RPC result lands before the tunnel-state event: frames
        // in between still report Connected and must not clear it.
        app.handle_command_result(disc.id, "Disconnect", Ok(CommandOutput::Unit));
        app.track_connecting();
        assert!(
            app.disconnect_requested,
            "intent cleared between RPC result and tunnel state"
        );
        assert!(!app.was_connected);

        // The disconnect lands: no auto-reconnect, no drop attempts.
        app.tunnel = Some(TunnelState::Disconnected);
        app.track_connecting();
        assert_eq!(app.drop_reconnect_attempts, 0);
        assert!(!app.disconnect_requested);
        assert!(!app.was_connected);
        assert!(commands.try_recv().is_err(), "no reconnect may be queued");
    }

    #[test]
    fn genuine_drop_still_auto_reconnects() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.tunnel = Some(connected_tunnel());
        app.track_connecting();
        assert!(app.was_connected);

        app.tunnel = Some(TunnelState::Disconnected);
        app.track_connecting();
        assert_eq!(app.drop_reconnect_attempts, 1);
        let connect = commands.try_recv().expect("auto-reconnect Connect queued");
        assert!(matches!(connect.command, Command::Connect));
    }

    #[test]
    fn watchdog_restart_still_reconnects_after_its_disconnect() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.tunnel = Some(connected_tunnel());
        app.disconnect();
        let disc = commands.try_recv().expect("Disconnect queued");
        // Watchdog re-arms right after calling disconnect().
        app.connect_auto_reconnect = true;
        app.handle_command_result(disc.id, "Disconnect", Ok(CommandOutput::Unit));

        app.tunnel = Some(TunnelState::Disconnected);
        app.track_connecting();
        assert_eq!(
            app.drop_reconnect_attempts, 0,
            "watchdog path, not drop path"
        );
        let connect = commands.try_recv().expect("watchdog Connect queued");
        assert!(matches!(connect.command, Command::Connect));
    }

    #[test]
    fn failed_disconnect_restores_drop_detection() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.tunnel = Some(connected_tunnel());
        app.track_connecting();
        app.disconnect();
        let disc = commands.try_recv().expect("Disconnect queued");
        app.handle_command_result(
            disc.id,
            "Disconnect",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );
        assert!(!app.disconnect_requested);
        assert!(
            app.was_connected,
            "tunnel still up after a failed disconnect"
        );

        // A later genuine drop still auto-reconnects.
        app.tunnel = Some(TunnelState::Disconnected);
        app.track_connecting();
        assert_eq!(app.drop_reconnect_attempts, 1);
        let connect = commands.try_recv().expect("auto-reconnect Connect queued");
        assert!(matches!(connect.command, Command::Connect));
    }

    #[test]
    fn split_tunnel_support_query_retries_after_failure_with_backoff() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());

        app.ensure_split_tunnel_supported();
        let query = commands.try_recv().expect("SplitTunnelSupported queued");
        assert!(matches!(query.command, Command::SplitTunnelSupported));

        // Still in flight: no duplicate query.
        app.ensure_split_tunnel_supported();
        assert!(commands.try_recv().is_err());

        app.handle_command_result(
            query.id,
            "Split tunnel supported",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );
        assert!(app.account_ui.split_tunnel_supported.is_none());
        assert!(app.account_ui.pending_split_tunnel_query.is_none());

        // Backoff gate: an immediate retry sends nothing.
        app.ensure_split_tunnel_supported();
        assert!(
            commands.try_recv().is_err(),
            "retry must wait out the backoff"
        );

        // Once the backoff instant has passed, the query is sent again.
        app.account_ui.split_tunnel_query_retry_after =
            Some(Instant::now() - Duration::from_secs(1));
        app.ensure_split_tunnel_supported();
        let retry = commands.try_recv().expect("retry query queued");
        assert!(matches!(retry.command, Command::SplitTunnelSupported));

        app.handle_command_result(
            retry.id,
            "Split tunnel supported",
            Ok(CommandOutput::Bool(true)),
        );
        assert_eq!(app.account_ui.split_tunnel_supported, Some(true));
        assert!(app.account_ui.split_tunnel_query_retry_after.is_none());

        // Answered: cached, never queried again this session.
        app.ensure_split_tunnel_supported();
        assert!(commands.try_recv().is_err());
    }

    fn dns_test_servers() -> Vec<DnsServer> {
        vec![DnsServer::Plain {
            address: "1.1.1.1".parse().unwrap(),
            port: Some(53),
            ip_proto: nym_vpn_lib_types::PlainDnsProtocol::Udp,
        }]
    }

    #[test]
    fn custom_dns_chain_step1_failure_aborts_and_rolls_back() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let before = app.config.as_ref().unwrap().custom_dns.clone();
        app.apply_custom_dns(CustomDnsSettings {
            enabled: true,
            dns_servers: dns_test_servers(),
        });
        let enable = commands.try_recv().expect("SetEnableCustomDns queued");
        assert!(matches!(enable.command, Command::SetEnableCustomDns(true)));
        assert!(app.config.as_ref().unwrap().custom_dns.enabled);

        app.handle_command_result(
            enable.id,
            "Set custom DNS",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );

        // Step 1 rolled back, step 2 never sent, chain cleared, draft kept.
        assert_eq!(app.config.as_ref().unwrap().custom_dns, before);
        assert!(
            commands.try_recv().is_err(),
            "servers step must not be sent"
        );
        assert!(app.account_ui.pending_chain.is_none());
        assert!(matches!(
            app.notice.as_ref().map(|n| n.kind),
            Some(NoticeKind::Danger)
        ));
    }

    #[test]
    fn custom_dns_chain_failure_skips_rollback_when_superseded() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.apply_custom_dns(CustomDnsSettings {
            enabled: true,
            dns_servers: dns_test_servers(),
        });
        let enable = commands.try_recv().expect("SetEnableCustomDns queued");

        // A newer authoritative config arrives mid-chain (revision bump):
        // the daemon now reports custom DNS enabled.
        let mut authoritative = VpnServiceConfig::default();
        authoritative.custom_dns.enabled = true;
        events_replay_config(&mut app, authoritative);
        while commands.try_recv().is_ok() {}

        app.handle_command_result(
            enable.id,
            "Set custom DNS",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );

        // Rollback skipped: the authoritative value stands, chain cleared.
        assert!(app.config.as_ref().unwrap().custom_dns.enabled);
        assert!(app.account_ui.pending_chain.is_none());
        assert!(app.notice.is_some());
    }

    #[test]
    fn custom_dns_chain_bridge_gone_mid_chain_rolls_back_unsent_step() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let before_servers = app.config.as_ref().unwrap().custom_dns.dns_servers.clone();
        app.apply_custom_dns(CustomDnsSettings {
            enabled: true,
            dns_servers: dns_test_servers(),
        });
        let enable = commands.try_recv().expect("SetEnableCustomDns queued");
        drop(commands); // bridge command channel is gone

        // Step 1 succeeds; sending step 2 finds no bridge.
        app.handle_command_result(enable.id, "Set custom DNS", Ok(CommandOutput::Unit));

        assert!(app.account_ui.pending_chain.is_none());
        assert_eq!(
            app.config.as_ref().unwrap().custom_dns.dns_servers,
            before_servers,
            "unsent step's optimistic write must be rolled back"
        );
        assert!(
            app.config.as_ref().unwrap().custom_dns.enabled,
            "committed step 1 stays applied"
        );
        assert!(matches!(app.daemon, Some(DaemonState::Down(_))));
        assert!(app.notice.is_some());
    }

    #[test]
    fn geo_exclusion_chain_applies_enabled_port_countries_in_order() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.account_ui.settings_ui.geo_draft = Some(crate::screens::settings::GeoDraft {
            dirty: true,
            ..Default::default()
        });
        let settings = GeoExclusionSettings {
            enabled: true,
            listen_port: 9999,
            excluded_countries: vec!["DE".to_owned(), "FR".to_owned()],
        };
        app.apply_geo_exclusion(settings.clone());

        let step1 = commands.try_recv().expect("GeoExclusionSetEnabled queued");
        assert!(matches!(
            step1.command,
            Command::GeoExclusionSetEnabled(true)
        ));
        assert!(app.config.as_ref().unwrap().geo_exclusion.enabled);
        app.handle_command_result(step1.id, "Geo exclusion", Ok(CommandOutput::Unit));

        let step2 = commands
            .try_recv()
            .expect("GeoExclusionSetListenPort queued");
        assert!(matches!(
            step2.command,
            Command::GeoExclusionSetListenPort(9999)
        ));
        assert_eq!(app.config.as_ref().unwrap().geo_exclusion.listen_port, 9999);
        app.handle_command_result(step2.id, "Geo exclusion", Ok(CommandOutput::Unit));

        let step3 = commands
            .try_recv()
            .expect("GeoExclusionSetCountries queued");
        assert!(matches!(
            &step3.command,
            Command::GeoExclusionSetCountries(countries) if countries == &settings.excluded_countries
        ));
        app.handle_command_result(step3.id, "Geo exclusion", Ok(CommandOutput::Unit));

        assert!(app.account_ui.pending_chain.is_none());
        assert_eq!(app.config.as_ref().unwrap().geo_exclusion, settings);
        let draft = app
            .account_ui
            .settings_ui
            .geo_draft
            .as_ref()
            .expect("geo draft exists");
        assert!(!draft.dirty, "finish_chain marks the geo draft clean");
        assert!(app.account_ui.settings_ui.geo_error.is_none());
    }

    #[test]
    fn mixnet_traffic_chain_maps_valid_values_and_rolls_back_failures() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let traffic = MixnetTrafficConfig {
            poisson_parameter_for_loop_cover_stream: Some(200),
            average_packet_delay: Some(0),
            message_sending_average_delay: Some(50),
            disable_poisson_rate: false,
            disable_background_cover_traffic: false,
            min_mixnode_performance: Some(70),
            min_gateway_mixnet_performance: None,
        };
        app.apply_mixnet_traffic(traffic.clone());
        let set = commands.try_recv().expect("SetMixnetTraffic queued");
        assert!(matches!(set.command, Command::SetMixnetTraffic(ref got) if got == &traffic));
        assert_eq!(app.config.as_ref().unwrap().mixnet_traffic, traffic);

        // The daemon rejects the value; the optimistic write is restored.
        app.handle_command_result(
            set.id,
            "Set mixnet tuning",
            Err(crate::bridge::SETTINGS_RPC_FAILED_CODE.to_owned()),
        );
        assert_eq!(
            app.config.as_ref().unwrap().mixnet_traffic,
            MixnetTrafficConfig::default()
        );

        // A success marks the screen draft clean via finish_chain.
        app.apply_mixnet_traffic(traffic);
        let set = commands.try_recv().expect("SetMixnetTraffic queued");
        app.account_ui.settings_ui.mixnet_draft = Some(crate::screens::settings::MixnetDraft {
            poisson: "999".to_owned(),
            ..Default::default()
        });
        app.handle_command_result(set.id, "Set mixnet tuning", Ok(CommandOutput::Unit));
        let draft = app
            .account_ui
            .settings_ui
            .mixnet_draft
            .as_ref()
            .expect("draft exists");
        assert!(!draft.dirty);
    }

    /// Feeds `config` to the app as an authoritative daemon config event.
    fn events_replay_config(app: &mut NymLiteApp, config: VpnServiceConfig) {
        app.apply_config(Box::new(config));
    }
}
