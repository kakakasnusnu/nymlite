//! Settings screen, ported from `nym-vpn-app/src/screens/Settings.tsx`.
//!
//! Every control drives the daemon through the command bridge; the UI applies
//! legacy optimistic updates and rolls back on RPC failure (Wave 5 editors run
//! as ordered apply chains with per-step rollback). The screen composes the
//! widget kit (cards, toggles, segmented controls, small buttons, badges,
//! tooltips) and preserves the legacy centered 820px card layout:
//!
//! - Connection: VPN mode, two-hop routing (WireGuard only), default exit
//!   class, Allow LAN, Enable IPv6, ad blocking, conflict detection, bridge
//!   mode.
//! - Startup: Launch with Windows (HKCU Run, shell), Connect on startup
//!   (daemon `auto_connect`) and Lockdown (daemon-enforced `lockdown_mode`).
//! - Custom DNS: enable toggle plus an editable server list (max 5) applied
//!   as one ordered chain.
//! - Privacy: network statistics, stats-when-disconnected and gateway
//!   geo-location filtering.
//! - Split tunneling (hidden until the service reports support): enabled
//!   toggle and an app list applied as clear + re-add.
//! - Advanced (collapsed by default): netstack, gateway independence,
//!   domain fronting, bridge transport, mixnet tuning (Mixnet mode only) and
//!   geo exclusion.
//! - Account: status badge, Refresh, Account ID + Copy, Traffic, Forget device.
//! - About: app version, daemon version/network and the GPLv3 blurb.
//!
//! `min_gateway_vpn_performance` has no proto RPC and is intentionally not
//! exposed.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, UiBuilder, pos2, vec2,
};
use nym_vpn_lib_types::{
    AccountControllerErrorStateReason, AccountControllerState, BridgeMode, BridgeTransport,
    CustomDnsSettings, DnsServer, ExitPoint, FrontingMode, GeoExclusionSettings,
    MixnetTrafficConfig, NymVpnSubscriptionKind, NymVpnSubscriptionStatus, Socks5State,
    Socks5Status, VpnAccountSummary, VpnServiceConfig,
};

use crate::app::{ChainKind, NoticeKind, NymLiteApp};
use crate::bridge::{DaemonState, ExitClass};
use crate::icons::{Icon, paint_icon};
use crate::nodes::{self, VpnMode};
use crate::theme;
use crate::widgets::{
    self,
    badges::{self, BadgeTone, BannerKind},
    buttons::{self, ButtonStyle},
    inputs, segmented, toggles, tooltips,
};

const GRID_MAX_WIDTH: f32 = 820.0;
const CARD_PAD_X: f32 = 18.0;
const COPY_FEEDBACK: Duration = Duration::from_millis(1500);

const VPN_MODE_OPTIONS: [&str; 2] = ["WireGuard", "Mixnet"];
const EXIT_CLASS_OPTIONS: [&str; 3] = ["Any", "Residential", "Datacenter"];
const BRIDGE_MODE_OPTIONS: [&str; 3] = ["Off", "Auto", "On"];
const FRONTING_OPTIONS: [&str; 3] = ["Off", "On retry", "Always"];
const TRANSPORT_OPTIONS: [&str; 4] = ["Automatic", "QUIC", "TLS", "SSH"];
const DNS_TYPE_OPTIONS: [&str; 4] = ["Plain", "TLS", "HTTPS", "QUIC"];

/// Maximum custom DNS servers, enforced by the daemon (`TooManyServers`).
pub const MAX_DNS_SERVERS: usize = 5;

/// DNS server kind exposed in the editor. The daemon's `Http3` variant is not
/// reachable from this screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DnsKind {
    #[default]
    Plain,
    Tls,
    Https,
    Quic,
}

impl DnsKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "Plain",
            Self::Tls => "TLS",
            Self::Https => "HTTPS",
            Self::Quic => "QUIC",
        }
    }

    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Tls,
            2 => Self::Https,
            3 => Self::Quic,
            _ => Self::Plain,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Plain => 0,
            Self::Tls => 1,
            Self::Https => 2,
            Self::Quic => 3,
        }
    }

    /// TLS, HTTPS and QUIC servers require a server name (SNI).
    fn needs_server_name(self) -> bool {
        !matches!(self, Self::Plain)
    }

    /// Only HTTPS servers accept an optional query path (defaults to
    /// `/dns-query`).
    fn uses_query_path(self) -> bool {
        matches!(self, Self::Https)
    }
}

/// One editable custom DNS server row (text draft; parsed on Apply).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DnsRowDraft {
    pub kind: DnsKind,
    pub address: String,
    pub port: String,
    pub server_name: String,
    pub query_path: String,
}

impl DnsRowDraft {
    /// Display draft for a daemon `DnsServer`.
    fn from_server(server: &DnsServer) -> Self {
        let (kind, address, port, server_name, query_path) = match server {
            DnsServer::Plain {
                address,
                port,
                ip_proto: _,
            } => (DnsKind::Plain, *address, *port, None, None),
            DnsServer::Tls {
                address,
                port,
                server_name,
            }
            | DnsServer::Quic {
                address,
                port,
                server_name,
            } => {
                let kind = if matches!(server, DnsServer::Tls { .. }) {
                    DnsKind::Tls
                } else {
                    DnsKind::Quic
                };
                (kind, *address, *port, Some(server_name.clone()), None)
            }
            DnsServer::Https {
                address,
                port,
                server_name,
                query_path,
            } => (
                DnsKind::Https,
                *address,
                *port,
                Some(server_name.clone()),
                query_path.clone(),
            ),
            DnsServer::Http3 {
                address,
                port,
                server_name,
                query_path,
            } => (
                DnsKind::Https,
                *address,
                *port,
                Some(server_name.clone()),
                query_path.clone(),
            ),
        };
        Self {
            kind,
            address: address.to_string(),
            port: port.map(|port| port.to_string()).unwrap_or_default(),
            server_name: server_name.unwrap_or_default(),
            query_path: query_path.unwrap_or_default(),
        }
    }

    /// Validates the row text and builds the daemon `DnsServer`. `label` is
    /// used in friendly validation errors ("Server 2: ...").
    fn build(&self, label: &str) -> Result<DnsServer, String> {
        let address = self.address.trim();
        let parsed = address
            .parse::<std::net::IpAddr>()
            .map_err(|_| format!("{label}: enter a valid IP address."))?;
        let port = parse_optional_port(&self.port, label)?;
        let server = match self.kind {
            DnsKind::Plain => DnsServer::Plain {
                address: parsed,
                port,
                ip_proto: nym_vpn_lib_types::PlainDnsProtocol::Udp,
            },
            DnsKind::Tls => DnsServer::Tls {
                address: parsed,
                port,
                server_name: self.required_server_name(label)?,
            },
            DnsKind::Https => DnsServer::Https {
                address: parsed,
                port,
                server_name: self.required_server_name(label)?,
                query_path: {
                    let path = self.query_path.trim();
                    (!path.is_empty()).then(|| path.to_owned())
                },
            },
            DnsKind::Quic => DnsServer::Quic {
                address: parsed,
                port,
                server_name: self.required_server_name(label)?,
            },
        };
        let mut server = server;
        // Client-side mirror of the daemon normalization (port 0 -> default,
        // query path gets its leading `/`).
        server.normalize();
        Ok(server)
    }

    fn required_server_name(&self, label: &str) -> Result<String, String> {
        let name = self.server_name.trim();
        if name.is_empty() {
            return Err(format!(
                "{label}: DNS over TLS, HTTPS and QUIC needs a server name (SNI)."
            ));
        }
        Ok(name.to_owned())
    }
}

/// Draft state of the custom DNS server editor.
#[derive(Debug, Default)]
pub struct DnsDraft {
    pub enabled: bool,
    pub rows: Vec<DnsRowDraft>,
    pub(crate) dirty: bool,
    pub(crate) revision: u64,
}

/// Draft state of the mixnet tuning block (numeric fields kept as text and
/// parsed on Apply so partial input never triggers a send).
#[derive(Debug, Clone, Default)]
pub struct MixnetDraft {
    pub poisson: String,
    pub avg_packet_delay: String,
    pub message_delay: String,
    pub disable_poisson_rate: bool,
    pub disable_cover_traffic: bool,
    pub min_mixnode: String,
    pub min_gateway: String,
    pub(crate) dirty: bool,
    pub(crate) revision: u64,
}

/// Split tunnel input state. The app list itself is rendered from the
/// authoritative config and add/remove apply immediately (single RPCs), so
/// the only draft state is the "add app path" input buffer.
#[derive(Debug, Clone, Default)]
pub struct SplitDraft {
    /// Input buffer for the "add app path" field.
    pub new_app: String,
    pub(crate) dirty: bool,
    pub(crate) revision: u64,
}

/// Draft state of the geo exclusion block.
#[derive(Debug, Clone, Default)]
pub struct GeoDraft {
    pub enabled: bool,
    pub port: String,
    pub countries: String,
    pub(crate) dirty: bool,
    pub(crate) revision: u64,
}

/// Ephemeral Settings-only UI state (confirmation step, transient copy label,
/// screen drafts for the DNS / mixnet / split tunnel / geo exclusion editors).
pub struct SettingsUiState {
    pub search_query: String,
    pub confirm_forget: bool,
    pub confirm_stats_reset: bool,
    pub copy_label: &'static str,
    pub copy_until: Option<Instant>,
    pub advanced_open: bool,
    pub dns_draft: Option<DnsDraft>,
    pub dns_error: Option<String>,
    pub mixnet_draft: Option<MixnetDraft>,
    pub mixnet_error: Option<String>,
    pub split_draft: Option<SplitDraft>,
    pub split_error: Option<String>,
    /// Cached split-tunnel app thumbnails by executable path.
    pub split_icons: crate::widgets::app_icon::AppIconCache,
    pub geo_draft: Option<GeoDraft>,
    pub geo_error: Option<String>,
    /// Local-logs card: viewer open state, last loaded tail, copy feedback.
    pub logs_open: bool,
    pub logs_tail: Option<String>,
    pub logs_copy_label: &'static str,
    pub logs_copy_until: Option<Instant>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            search_query: String::new(),
            confirm_forget: false,
            confirm_stats_reset: false,
            copy_label: "Copy",
            copy_until: None,
            advanced_open: false,
            dns_draft: None,
            dns_error: None,
            mixnet_draft: None,
            mixnet_error: None,
            split_draft: None,
            split_error: None,
            split_icons: crate::widgets::app_icon::AppIconCache::default(),
            geo_draft: None,
            geo_error: None,
            logs_open: false,
            logs_tail: None,
            logs_copy_label: "Copy recent",
            logs_copy_until: None,
        }
    }
}

/// Bookkeeping shared by all screen drafts: while a draft is dirty it keeps
/// the user's in-progress edits across authoritative config events; a clean
/// draft is rebuilt whenever the config revision moves.
trait Draft {
    fn dirty(&self) -> bool;
    fn revision(&self) -> u64;
}

macro_rules! impl_draft {
    ($($t:ty),*) => {
        $(impl Draft for $t {
            fn dirty(&self) -> bool {
                self.dirty
            }

            fn revision(&self) -> u64 {
                self.revision
            }
        })*
    };
}

impl_draft!(DnsDraft, MixnetDraft, SplitDraft, GeoDraft);

/// Rebuilds a draft slot when it is missing or clean-but-stale (authoritative
/// config events win; dirty drafts keep the user's edits for retry).
fn refresh_draft<D: Draft>(slot: &mut Option<D>, revision: u64, rebuild: impl FnOnce() -> D) {
    let stale = match slot {
        None => true,
        Some(draft) => !draft.dirty() && draft.revision() != revision,
    };
    if stale {
        *slot = Some(rebuild());
    }
}

/// Rebuilds all screen drafts from `config` (non-dirty ones only).
pub(crate) fn sync_drafts(app: &mut NymLiteApp, config: &VpnServiceConfig, revision: u64) {
    let ui = &mut app.account_ui.settings_ui;
    refresh_draft(&mut ui.dns_draft, revision, || {
        dns_draft_from_config(config, revision)
    });
    refresh_draft(&mut ui.mixnet_draft, revision, || {
        mixnet_draft_from_config(config, revision)
    });
    refresh_draft(&mut ui.split_draft, revision, || {
        split_draft_from_config(config, revision)
    });
    refresh_draft(&mut ui.geo_draft, revision, || {
        geo_draft_from_config(config, revision)
    });
}

/// Marks the matching screen draft clean after its ordered apply chain
/// finished successfully; the next config event refreshes it.
pub(crate) fn finish_chain(app: &mut NymLiteApp, kind: ChainKind) {
    let ui = &mut app.account_ui.settings_ui;
    match kind {
        ChainKind::CustomDns => {
            if let Some(draft) = &mut ui.dns_draft {
                draft.dirty = false;
            }
            ui.dns_error = None;
        }
        ChainKind::Mixnet => {
            if let Some(draft) = &mut ui.mixnet_draft {
                draft.dirty = false;
            }
            ui.mixnet_error = None;
        }
        ChainKind::GeoExclusion => {
            if let Some(draft) = &mut ui.geo_draft {
                draft.dirty = false;
            }
            ui.geo_error = None;
        }
    }
}

fn dns_draft_from_config(config: &VpnServiceConfig, revision: u64) -> DnsDraft {
    DnsDraft {
        enabled: config.custom_dns.enabled,
        rows: config
            .custom_dns
            .dns_servers
            .iter()
            .map(DnsRowDraft::from_server)
            .collect(),
        dirty: false,
        revision,
    }
}

fn mixnet_draft_from_config(config: &VpnServiceConfig, revision: u64) -> MixnetDraft {
    let traffic = &config.mixnet_traffic;
    MixnetDraft {
        poisson: opt_to_text(traffic.poisson_parameter_for_loop_cover_stream),
        avg_packet_delay: opt_to_text(traffic.average_packet_delay),
        message_delay: opt_to_text(traffic.message_sending_average_delay),
        disable_poisson_rate: traffic.disable_poisson_rate,
        disable_cover_traffic: traffic.disable_background_cover_traffic,
        min_mixnode: opt_to_text(traffic.min_mixnode_performance),
        min_gateway: opt_to_text(traffic.min_gateway_mixnet_performance),
        dirty: false,
        revision,
    }
}

fn opt_to_text(value: Option<impl std::fmt::Display>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn split_draft_from_config(_config: &VpnServiceConfig, revision: u64) -> SplitDraft {
    SplitDraft {
        new_app: String::new(),
        dirty: false,
        revision,
    }
}

fn geo_draft_from_config(config: &VpnServiceConfig, revision: u64) -> GeoDraft {
    GeoDraft {
        enabled: config.geo_exclusion.enabled,
        port: config.geo_exclusion.listen_port.to_string(),
        countries: config.geo_exclusion.excluded_countries.join(", "),
        dirty: false,
        revision,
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
    confirm_stats_reset: bool,
    /// Optimistic SOCKS5 toggle while its RPC is in flight.
    socks5_desired: Option<bool>,
    copy_label: &'static str,
    daemon: Option<DaemonState>,
    launch_with_windows: bool,
    /// Collapsed-by-default Advanced card state.
    advanced_open: bool,
    /// Cached `is_split_tunnel_supported` (`None` while unknown).
    split_supported: Option<bool>,
    /// Settings search query (last frame's value; cloned before rendering).
    search_query: String,
    /// True while a split tunnel app add/remove RPC is in flight.
    split_busy: bool,
    /// Kind of the in-flight ordered apply chain, if any (disables the
    /// matching Apply button).
    chain: Option<ChainKind>,
    /// Current authoritative config revision (draft freshness).
    config_revision: u64,
    /// App-side "reset used servers on Refresh" preference.
    reset_used_on_refresh: bool,
    /// Last daemon-reported SOCKS5 status, if fetched.
    socks5_status: Option<Socks5Status>,
    /// Local log directory display path + total bytes (current + previous).
    log_dir: String,
    log_bytes: u64,
}

const CONNECTION_KEYWORDS: &str = "Connection vpn mode wireguard mixnet two-hop exit class \
    residential datacenter allow lan ipv6 ad blocking tracker conflict detection bridge \
    censorship auto layered encryption metadata gateway country region pinning fast second \
    automatic selection pinned specific overrides next local devices reach machine \
    refresh reset used servers exit history rotation fresh 24h clear \
    route support known domains warn another firewall interceptor detected entry plain first";
const STARTUP_KEYWORDS: &str = "Startup launch windows autostart sign in connect on startup \
    auto-connect auto_connect lockdown kill switch block traffic disconnected service tunnel \
    shell run key automatically";
const DNS_KEYWORDS: &str = "Custom DNS dns resolver resolvers server servers plain tls https \
    quic doh dot ip port server name sni query path apply revert quad9 default allow";
const PRIVACY_KEYWORDS: &str = "Privacy network statistics stats anonymous usage share \
    disconnected geo-location geo location filter gateway country seed identity reset";
const SPLIT_TUNNEL_KEYWORDS: &str = "Split tunneling split tunnel applications apps bypass \
    executable path add remove listed application";
const ADVANCED_KEYWORDS: &str = "Advanced network settings netstack userspace gateway \
    independence family networks subnets notifications domain fronting camouflage https \
    bridge transport quic tls ssh mixnet tuning loop cover poisson packet delay message \
    delay cover traffic mixnode performance floor geo exclusion countries socks5 port \
    listen gateway selection";
const ACCOUNT_KEYWORDS: &str = "Account status active refresh account id copy clipboard \
    traffic usage bandwidth plan subscription forget device remove recovery phrase logged \
    out usage";
const ABOUT_KEYWORDS: &str = "About version nymvpn nymlite daemon service network gplv3 \
    licence license trademark open-source";
const LOGS_KEYWORDS: &str = "Local logs log logs file files troubleshooting diagnostics \
    debug tail view copy open folder recent entries";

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
    SetTwoHop(bool),
    SetNetstack(bool),
    SetGeoLocationFilter(bool),
    SetGatewayIndependence(bool),
    SetIndependenceNotifications(bool),
    SetNetworkStats(bool),
    SetStatsDisconnected(bool),
    SetSplitTunnelEnabled(bool),
    SetFronting(FrontingMode),
    SetTransportPref(Option<BridgeTransport>),
    ToggleAdvanced,
    AddDnsRow,
    RemoveDnsRow(usize),
    ApplyDns(CustomDnsSettings),
    RevertDns,
    ApplyMixnet(MixnetTrafficConfig),
    RevertMixnet,
    AddSplitApp,
    RemoveSplitApp(String),
    ApplyGeo(GeoExclusionSettings),
    RevertGeo,
    SetResetUsedOnRefresh(bool),
    SetEnableQuad9(bool),
    ResetStatsSeed,
    StartStatsReset,
    CancelStatsReset,
    SetSocks5Enabled(bool),
    ToggleLogs,
    OpenLogsFolder,
    CopyLogs(String),
    RefreshAccount,
    CopyAccountId(String),
    StartForget,
    ConfirmForget,
    CancelForget,
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, _now: f64) {
    app.ensure_account_details();
    app.ensure_split_tunnel_supported();
    app.ensure_socks5_status();

    if let Some(until) = app.account_ui.settings_ui.copy_until
        && Instant::now() >= until
    {
        app.account_ui.settings_ui.copy_label = "Copy";
        app.account_ui.settings_ui.copy_until = None;
    }

    let Some(config) = app.config.as_ref().map(|config| config.as_ref().clone()) else {
        render_unavailable(app, ctx);
        return;
    };

    // Authoritative config events refresh non-dirty drafts before rendering.
    let config_revision = app.config_revision();
    sync_drafts(app, &config, config_revision);

    let snapshot = Snapshot {
        config,
        account_state: app.account.clone(),
        account_id: app.account_ui.account_id.clone(),
        account_summary: app.account_ui.account_summary.clone(),
        exit_class_pref: app.exit_class_pref,
        account_refreshing: app.account_ui.account_refreshing,
        forget_busy: app.account_ui.forget_busy,
        confirm_forget: app.account_ui.settings_ui.confirm_forget,
        confirm_stats_reset: app.account_ui.settings_ui.confirm_stats_reset,
        socks5_desired: app.socks5_desired,
        copy_label: app.account_ui.settings_ui.copy_label,
        daemon: app.daemon.clone(),
        launch_with_windows: crate::shell::launch_on_startup(),
        advanced_open: app.account_ui.settings_ui.advanced_open,
        split_supported: app.account_ui.split_tunnel_supported,
        search_query: app.account_ui.settings_ui.search_query.clone(),
        split_busy: app.split_tunnel_apps_busy(),
        chain: app.pending_chain_kind(),
        config_revision,
        reset_used_on_refresh: app.reset_used_on_refresh,
        socks5_status: app.socks5_status.clone(),
        log_dir: crate::shell::logger::log_dir().display().to_string(),
        log_bytes: {
            let (_, cur, old) =
                crate::shell::logger::log_file_info(&crate::shell::logger::log_dir());
            cur + old
        },
    };
    let mut actions: Vec<Action> = Vec::new();

    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG).inner_margin(Margin {
            left: 32,
            right: 32,
            top: 26,
            bottom: 36,
        }))
        .show(ctx, |ui| {
            widget_scroll(ui, |ui| {
                // Centered 820px column (legacy `.container` margin auto).
                let avail_w = ui.available_width();
                let grid_w = avail_w.min(GRID_MAX_WIDTH);
                let offset_x = grid_offset_x(avail_w, grid_w);
                let grid_rect = Rect::from_min_size(
                    pos2(ui.cursor().left() + offset_x, ui.cursor().top()),
                    vec2(grid_w, ui.available_height()),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(grid_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_width(grid_w);
                        let ui_state = &mut app.account_ui.settings_ui;
                        // No page title: the top bar already labels this tab.
                        inputs::search_input(
                            ui,
                            &mut ui_state.search_query,
                            "Search settings",
                            grid_w,
                        );
                        ui.add_space(18.0);
                        let query = &snapshot.search_query;
                        let searching = !query.trim().is_empty();
                        let show_connection = search_matches(query, CONNECTION_KEYWORDS);
                        let show_startup = search_matches(query, STARTUP_KEYWORDS);
                        let show_dns = search_matches(query, DNS_KEYWORDS);
                        let show_privacy = search_matches(query, PRIVACY_KEYWORDS);
                        let show_split = snapshot.split_supported == Some(true)
                            && search_matches(query, SPLIT_TUNNEL_KEYWORDS);
                        let show_advanced = search_matches(query, ADVANCED_KEYWORDS);
                        let show_account = search_matches(query, ACCOUNT_KEYWORDS);
                        let show_about = search_matches(query, ABOUT_KEYWORDS);
                        let show_logs = search_matches(query, LOGS_KEYWORDS);
                        let any_matched = show_connection
                            || show_startup
                            || show_dns
                            || show_privacy
                            || show_split
                            || show_advanced
                            || show_account
                            || show_about
                            || show_logs;
                        let mut first = true;
                        if show_connection {
                            connection_card(ui, grid_w, &snapshot, &mut actions);
                            first = false;
                        }
                        if show_startup {
                            if !first {
                                ui.add_space(18.0);
                            }
                            startup_card(ui, grid_w, &snapshot, &mut actions);
                            first = false;
                        }
                        if show_dns {
                            if !first {
                                ui.add_space(18.0);
                            }
                            dns_card(ui, grid_w, &snapshot, ui_state, &mut actions);
                            first = false;
                        }
                        if show_privacy {
                            if !first {
                                ui.add_space(18.0);
                            }
                            privacy_card(ui, grid_w, &snapshot, &mut actions);
                            first = false;
                        }
                        if show_split {
                            if !first {
                                ui.add_space(18.0);
                            }
                            split_tunnel_card(ui, grid_w, &snapshot, ui_state, &mut actions);
                            first = false;
                        }
                        if show_advanced {
                            if !first {
                                ui.add_space(18.0);
                            }
                            advanced_card(ui, grid_w, &snapshot, ui_state, &mut actions);
                            first = false;
                        }
                        if show_account {
                            if !first {
                                ui.add_space(18.0);
                            }
                            account_card(ui, grid_w, &snapshot, &mut actions);
                            first = false;
                        }
                        if show_about {
                            if !first {
                                ui.add_space(18.0);
                            }
                            about_card(ui, grid_w, &snapshot);
                            first = false;
                        }
                        if show_logs {
                            if !first {
                                ui.add_space(18.0);
                            }
                            logs_card(
                                ui,
                                grid_w,
                                &snapshot.log_dir,
                                snapshot.log_bytes,
                                ui_state,
                                &mut actions,
                            );
                        }
                        if searching && !any_matched {
                            let text = format!("No settings match \"{}\"", snapshot.search_query);
                            card(ui, "Search", grid_w, |ui| {
                                block(ui, grid_w, |ui| {
                                    ui.label(RichText::new(text).size(12.5).color(theme::TEXT_DIM));
                                });
                            });
                        }
                    },
                );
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
            Action::SetTwoHop(value) => app.set_two_hop(value),
            Action::SetNetstack(value) => app.set_netstack(value),
            Action::SetGeoLocationFilter(value) => app.set_enable_geo_location(value),
            Action::SetGatewayIndependence(value) => app.set_gateway_independence(value),
            Action::SetIndependenceNotifications(value) => {
                app.set_gateway_independence_notifications(value)
            }
            Action::SetNetworkStats(value) => app.set_network_stats_enabled(value),
            Action::SetStatsDisconnected(value) => app.set_network_stats_allow_disconnected(value),
            Action::SetSplitTunnelEnabled(value) => app.set_split_tunnel_enabled(value),
            Action::SetFronting(mode) => app.set_fronting_mode(mode),
            Action::SetTransportPref(pref) => app.set_transport_preference(pref),
            Action::ToggleAdvanced => {
                app.account_ui.settings_ui.advanced_open = !snapshot.advanced_open;
            }
            Action::AddDnsRow => {
                if let Some(draft) = &mut app.account_ui.settings_ui.dns_draft
                    && draft.rows.len() < MAX_DNS_SERVERS
                {
                    draft.rows.push(DnsRowDraft::default());
                    draft.dirty = true;
                }
            }
            Action::RemoveDnsRow(index) => {
                if let Some(draft) = &mut app.account_ui.settings_ui.dns_draft {
                    draft.rows.remove(index);
                    draft.dirty = true;
                }
            }
            Action::ApplyDns(settings) => app.apply_custom_dns(settings),
            Action::RevertDns => {
                let ui = &mut app.account_ui.settings_ui;
                ui.dns_draft = Some(dns_draft_from_config(&snapshot.config, config_revision));
                ui.dns_error = None;
            }
            Action::ApplyMixnet(traffic) => app.apply_mixnet_traffic(traffic),
            Action::RevertMixnet => {
                let ui = &mut app.account_ui.settings_ui;
                ui.mixnet_draft = Some(mixnet_draft_from_config(&snapshot.config, config_revision));
                ui.mixnet_error = None;
            }
            Action::AddSplitApp => {
                let ui = &mut app.account_ui.settings_ui;
                if let Some(draft) = &mut ui.split_draft {
                    let existing: Vec<String> = snapshot
                        .config
                        .split_tunnel
                        .apps
                        .iter()
                        .map(|a| a.path.clone())
                        .collect();
                    match validate_new_split_app(&draft.new_app, &existing) {
                        Ok(path) => {
                            draft.new_app = String::new();
                            draft.dirty = false;
                            ui.split_error = None;
                            app.add_split_tunnel_app(path);
                        }
                        Err(text) => {
                            ui.split_error = Some(text);
                        }
                    }
                }
            }
            Action::RemoveSplitApp(path) => {
                app.account_ui.settings_ui.split_icons.evict(&path);
                app.remove_split_tunnel_app(path);
            }
            Action::ApplyGeo(settings) => app.apply_geo_exclusion(settings),
            Action::RevertGeo => {
                let ui = &mut app.account_ui.settings_ui;
                ui.geo_draft = Some(geo_draft_from_config(&snapshot.config, config_revision));
                ui.geo_error = None;
            }
            Action::SetResetUsedOnRefresh(value) => app.set_reset_used_on_refresh(value),
            Action::SetEnableQuad9(value) => app.set_enable_quad9(value),
            Action::ResetStatsSeed => {
                app.account_ui.settings_ui.confirm_stats_reset = false;
                app.reset_network_stats_seed();
            }
            Action::StartStatsReset => app.account_ui.settings_ui.confirm_stats_reset = true,
            Action::CancelStatsReset => app.account_ui.settings_ui.confirm_stats_reset = false,
            Action::SetSocks5Enabled(value) => app.set_socks5_enabled(value),
            Action::ToggleLogs => toggle_logs(app),
            Action::OpenLogsFolder => open_logs_folder(app),
            Action::CopyLogs(text) => copy_logs(app, ctx, text),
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
    if let Some(until) = app.account_ui.settings_ui.logs_copy_until {
        let now = Instant::now();
        if until > now {
            ctx.request_repaint_after(until - now);
        } else {
            app.account_ui.settings_ui.logs_copy_label = "Copy recent";
            app.account_ui.settings_ui.logs_copy_until = None;
        }
    }
}

fn render_unavailable(app: &mut NymLiteApp, ctx: &egui::Context) {
    // Local logs stay accessible while the daemon is down — exactly when
    // they matter most. Daemon-backed cards remain hidden behind the banner.
    let log_dir = crate::shell::logger::log_dir();
    let (_, cur, old) = crate::shell::logger::log_file_info(&log_dir);
    let log_bytes = cur + old;
    let log_dir_text = log_dir.display().to_string();
    let mut actions: Vec<Action> = Vec::new();
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG).inner_margin(Margin {
            left: 32,
            right: 32,
            top: 26,
            bottom: 36,
        }))
        .show(ctx, |ui| {
            widget_scroll(ui, |ui| {
                // Same centered 820px column as the populated screen.
                let avail_w = ui.available_width();
                let grid_w = avail_w.min(GRID_MAX_WIDTH);
                let offset_x = grid_offset_x(avail_w, grid_w);
                let grid_rect = Rect::from_min_size(
                    pos2(ui.cursor().left() + offset_x, ui.cursor().top()),
                    vec2(grid_w, ui.available_height()),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(grid_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_width(grid_w);
                        // No page title: the top bar already labels this tab.
                        badges::banner(
                            ui,
                            BannerKind::Warn,
                            Icon::Alert,
                            None,
                            "Settings are unavailable until the VPN service is reachable.",
                        );
                        ui.add_space(18.0);
                        let ui_state = &mut app.account_ui.settings_ui;
                        logs_card(ui, grid_w, &log_dir_text, log_bytes, ui_state, &mut actions);
                    },
                );
            });
        });
    for action in actions {
        match action {
            Action::ToggleLogs => toggle_logs(app),
            Action::OpenLogsFolder => open_logs_folder(app),
            Action::CopyLogs(text) => copy_logs(app, ctx, text),
            _ => {}
        }
    }
}

fn toggle_logs(app: &mut NymLiteApp) {
    let ui = &mut app.account_ui.settings_ui;
    ui.logs_open = !ui.logs_open;
    if ui.logs_open {
        let tail =
            crate::shell::logger::recent_tail(&crate::shell::logger::log_dir(), 100, 256 * 1024);
        ui.logs_tail = Some(tail);
    }
}

fn open_logs_folder(app: &mut NymLiteApp) {
    if let Err(err) = crate::shell::external::open_log_folder() {
        app.push_notice(NoticeKind::Danger, err);
    }
}

fn copy_logs(app: &mut NymLiteApp, ctx: &egui::Context, text: String) {
    ctx.copy_text(text);
    let ui = &mut app.account_ui.settings_ui;
    ui.logs_copy_label = "Copied";
    ui.logs_copy_until = Some(Instant::now() + COPY_FEEDBACK);
}

/// Local logs card: path/size, open-folder, recent-tail viewer and copy.
/// App-shell log only (daemon service logs are not reachable via the bridge).
fn logs_card(
    ui: &mut Ui,
    width: f32,
    log_dir: &str,
    log_bytes: u64,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    card(ui, "Local logs", width, |ui| {
        block(ui, width, |ui| {
            row_label(ui, "Local logs");
            row_desc(
                ui,
                &format!(
                    "{} ({:.0} KB on disk; keeps the last ~4 MB). \
                     For troubleshooting — don't share publicly.",
                    log_dir,
                    log_bytes as f32 / 1024.0
                ),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if buttons::small_button(ui, "Open logs folder", ButtonStyle::Secondary).clicked() {
                    actions.push(Action::OpenLogsFolder);
                }
                let view_label = if ui_state.logs_open {
                    "Hide recent"
                } else {
                    "View recent"
                };
                if buttons::small_button(ui, view_label, ButtonStyle::Secondary).clicked() {
                    actions.push(Action::ToggleLogs);
                }
                if ui_state.logs_open
                    && let Some(tail) = ui_state.logs_tail.clone()
                    && !tail.is_empty()
                    && buttons::small_button(ui, ui_state.logs_copy_label, ButtonStyle::Ghost)
                        .clicked()
                {
                    actions.push(Action::CopyLogs(tail));
                }
            });
        });
        if ui_state.logs_open {
            block(ui, width, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("settings-logs")
                    .stick_to_bottom(true)
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match ui_state.logs_tail.as_deref() {
                        Some(tail) if !tail.is_empty() => {
                            ui.label(
                                RichText::new(tail)
                                    .monospace()
                                    .size(11.0)
                                    .color(theme::TEXT_2),
                            );
                        }
                        _ => {
                            ui.label(
                                RichText::new("No log entries yet.")
                                    .size(12.5)
                                    .color(theme::TEXT_DIM),
                            );
                        }
                    });
            });
        }
    });
}

fn widget_scroll(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("settings-scroll")
        .auto_shrink([false, false])
        .show(ui, add);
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

/// `row` gated on a settings-search predicate (see `search_matches`).
fn filtered_row(
    ui: &mut Ui,
    width: f32,
    control_w: f32,
    visible: bool,
    add_text: impl FnOnce(&mut Ui),
    add_control: impl FnOnce(&mut Ui),
) {
    if visible {
        row(ui, width, control_w, add_text, add_control);
    }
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
    widgets::text_width(ui.painter(), label, theme::font_semibold(12.5)) + 26.0
}

fn connection_card(ui: &mut Ui, width: f32, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    let config = &snapshot.config;
    card(ui, "Connection", width, |ui| {
        // VPN mode
        let mode = VpnMode::from_config(config);
        let mode_index = if mode == VpnMode::Wg { 0 } else { 1 };
        let ctrl_w = segmented_width(ui, &VPN_MODE_OPTIONS);
        filtered_row(
            ui,
            width,
            ctrl_w,
            search_matches(
                &snapshot.search_query,
                "VPN mode WireGuard fast two-hop mixnet layered encryption metadata \
                 protection routing connection",
            ),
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

        // Two-hop routing (WireGuard only; the mixnet is always two-hop)
        let mode_is_wg = mode == VpnMode::Wg;
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Two-hop routing WireGuard second hop mixnet always routes two hops cover",
            ),
            |ui| {
                row_label(ui, "Two-hop routing");
                if mode_is_wg {
                    row_desc(
                        ui,
                        "Route WireGuard traffic through a second Nym hop for extra cover.",
                    );
                } else {
                    row_desc(ui, "The mixnet always routes through two hops.");
                }
            },
            |ui| {
                ui.add_enabled_ui(mode_is_wg, |ui| {
                    if let Some(value) = toggle_control(
                        ui,
                        config.enable_two_hop,
                        "Two-hop routing",
                        "Route WireGuard traffic through a second Nym hop for extra cover.",
                    ) {
                        actions.push(Action::SetTwoHop(value));
                    }
                });
            },
        );

        // Default exit class
        let ctrl_w = segmented_width(ui, &EXIT_CLASS_OPTIONS);
        let selected = exit_class_index(snapshot.exit_class_pref);
        let overridden = exit_class_note(&config.exit_point);
        filtered_row(
            ui,
            width,
            ctrl_w,
            search_matches(
                &snapshot.search_query,
                "Default exit class automatic exit selection country region residential \
                 datacenter gateway pinning pinned overridden",
            ),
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

        // Reset used servers on Refresh (app-side preference, persisted
        // with the Locations prefs; clears the 24h exit rotation history
        // on each successful Refresh — current exit still excluded).
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Reset used servers on Refresh refresh reset used servers exit history \
                 rotation fresh 24h clear picked again",
            ),
            |ui| {
                row_label(ui, "Reset used servers on Refresh");
                row_desc(
                    ui,
                    "Clear the 24-hour exit rotation history each time you press \
                     Refresh, so a recently used exit country can be picked again \
                     (your current exit is still excluded).",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    snapshot.reset_used_on_refresh,
                    "Reset used servers on Refresh",
                    "Clear the exit rotation history on each successful Refresh.",
                ) {
                    actions.push(Action::SetResetUsedOnRefresh(value));
                }
            },
        );

        // Allow LAN
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Allow LAN local network devices reach machine",
            ),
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
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Enable IPv6 route ipv6 tunnel disable network support",
            ),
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
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Ad blocking ad tracker domains dns block known",
            ),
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
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Conflict detection warn another vpn firewall dns interceptor detected",
            ),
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
        filtered_row(
            ui,
            width,
            ctrl_w,
            search_matches(
                &snapshot.search_query,
                "Bridge mode bridge entry connection censorship auto plain needed",
            ),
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
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Launch with Windows start automatically sign in startup apps windows \
                 autostart shell run key",
            ),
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
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Connect on startup tunnel automatically service starts auto-connect \
                 auto_connect account added",
            ),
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

        // Always-on kill switch (daemon-enforced during Connecting/Error/
        // reconnecting; not a toggle — like Mullvad and the official Nym app)
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Kill switch always on block traffic drop reconnect connecting error leak \
                 enforced cannot turn off",
            ),
            |ui| {
                row_label_with_badge(
                    ui,
                    Icon::Shield,
                    "Kill switch",
                    Some(("Always on".to_owned(), BadgeTone::Neutral)),
                );
                row_desc(
                    ui,
                    "Enforced by the VPN service, not a NymLite setting: traffic is \
                     blocked whenever the tunnel is connecting, reconnecting or in an \
                     error state, so nothing can leak unprotected while a connection is \
                     being established or recovered. Always active; cannot be turned off.",
                );
            },
            |ui| {
                let mut on = true;
                ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                    let response = toggles::toggle(ui, &mut on);
                    let _ = tooltips::attach_titled_tooltip(
                        response,
                        "Kill switch",
                        "Always on (daemon-enforced, not a NymLite setting): the VPN \
                         service blocks all non-tunnel traffic while connecting, \
                         reconnecting or in an error state. It cannot be turned off.",
                    );
                });
            },
        );

        // Lockdown (daemon-enforced block while fully disconnected, including before the UI starts)
        filtered_row(
            ui,
            width,
            40.0,
            search_matches(
                &snapshot.search_query,
                "Lockdown kill switch block non-tunnel traffic disconnected not running \
                 startup service enforced",
            ),
            |ui| {
                row_label(ui, "Lockdown");
                row_desc(
                    ui,
                    "Additionally block all non-tunnel traffic while fully disconnected, \
                     including while NymLite is not running. The kill switch above already \
                     blocks traffic during connecting/reconnecting/errors; Lockdown extends \
                     blocking to the disconnected state itself. When off, traffic uses your \
                     normal connection while disconnected.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.lockdown_mode,
                    "Lockdown",
                    "Lockdown: block all non-tunnel traffic whenever the VPN is \
                     disconnected (extends the always-on kill switch to the fully \
                     disconnected state). Enforced by the VPN service, so it stays \
                     active during startup and while the app is closed.",
                ) {
                    actions.push(Action::SetLockdownMode(value));
                }
            },
        );
    });
}

/// Separator + padded block with one content closure (editor rows mutate a
/// single draft, so unlike `row` they need only one closure).
fn block(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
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
                .show(ui, add);
        });
}

/// Editor row: text/desc on the left, one input control on the right.
fn field_row(
    ui: &mut Ui,
    width: f32,
    title: &str,
    desc: &str,
    control_w: f32,
    add_control: impl FnOnce(&mut Ui),
) {
    block(ui, width, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let content_w = (width - CARD_PAD_X * 2.0).max(0.0);
            let text_w = (content_w - control_w - 16.0).max(80.0);
            ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(text_w);
                row_label(ui, title);
                row_desc(ui, desc);
            });
            ui.allocate_ui_with_layout(vec2(control_w, 0.0), Layout::top_down(Align::Max), |ui| {
                add_control(ui);
            });
        });
    });
}

/// Right-aligned Apply / Revert controls for an editor. `on_apply` validates
/// and returns the action to push (or sets an error and returns `None`).
#[allow(clippy::too_many_arguments)]
fn apply_row(
    ui: &mut Ui,
    width: f32,
    error: Option<&str>,
    dirty: bool,
    busy: bool,
    apply_label: &'static str,
    revert: Action,
    on_apply: impl FnOnce() -> Option<Action>,
    actions: &mut Vec<Action>,
) {
    block(ui, width, |ui| {
        if let Some(text) = error {
            ui.label(RichText::new(text).size(12.5).color(theme::DANGER));
            ui.add_space(8.0);
        }
        let revert_w = small_btn_width(ui, "Revert");
        let apply_w = small_btn_width(ui, apply_label);
        let group_w = revert_w + 6.0 + apply_w;
        let avail = ui.available_width().max(group_w);
        let (rect, _) = ui.allocate_exact_size(vec2(avail, 26.0), Sense::hover());
        let group_rect = Rect::from_min_size(
            pos2(rect.right() - group_w, rect.top()),
            vec2(group_w, 26.0),
        );
        inputs::child_ui_at(ui, group_rect, Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if buttons::small_button(ui, "Revert", ButtonStyle::Ghost).clicked() {
                actions.push(revert);
            }
            let mut clicked = false;
            ui.add_enabled_ui(dirty && !busy, |ui| {
                if buttons::small_button(ui, apply_label, ButtonStyle::Primary).clicked() {
                    clicked = true;
                }
            });
            if clicked && let Some(action) = on_apply() {
                actions.push(action);
            }
        });
    });
}

/// Collapsed/expanded chevron for the Advanced card header.
fn paint_chevron(painter: &egui::Painter, center: Pos2, size: f32, color: Color32, expanded: bool) {
    let scale = size / 24.0;
    let raw = [(9.0_f32, 5.0_f32), (16.0, 12.0), (9.0, 19.0)];
    let rotate = |(x, y): (f32, f32)| -> Pos2 {
        let dx = (x - 12.0) * scale;
        let dy = (y - 12.0) * scale;
        if expanded {
            // Rotate 90° clockwise (ChevronRight -> ChevronDown).
            pos2(center.x - dy, center.y + dx)
        } else {
            pos2(center.x + dx, center.y + dy)
        }
    };
    let points: Vec<Pos2> = raw.iter().map(|&p| rotate(p)).collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.8 * scale, color)));
}

/// Custom DNS card: enable toggle plus an editable server list (max 5) that
/// is applied as one ordered chain (enable first, then the server list).
fn dns_card(
    ui: &mut Ui,
    width: f32,
    snapshot: &Snapshot,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    card(ui, "Custom DNS", width, |ui| {
        let Some(draft) = ui_state.dns_draft.as_mut() else {
            return;
        };
        let busy = snapshot.chain == Some(ChainKind::CustomDns);

        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Custom DNS");
                row_desc(
                    ui,
                    "Use your own resolvers while connected (at most 5 servers). \
                     DNS over TLS, HTTPS and QUIC needs a server name.",
                );
            },
            |ui| {
                let current = draft.enabled;
                if let Some(value) = toggle_control(
                    ui,
                    current,
                    "Custom DNS",
                    "Use your own resolvers while connected.",
                ) {
                    draft.enabled = value;
                    draft.dirty = true;
                }
            },
        );

        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Allow Quad9 in default DNS");
                row_desc(
                    ui,
                    "Include Quad9 resolvers when using the default DNS servers \
                     (has no effect while custom DNS is on).",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    snapshot.config.default_dns.enable_quad9,
                    "Allow Quad9 in default DNS",
                    "Include Quad9 resolvers in the default DNS servers.",
                ) {
                    actions.push(Action::SetEnableQuad9(value));
                }
            },
        );

        for index in 0..draft.rows.len() {
            let kind_salt = format!("settings-dns-kind-{index}");
            block(ui, width, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let row_draft = &mut draft.rows[index];
                    if let Some(kind_index) = segmented_control(
                        ui,
                        &kind_salt,
                        &DNS_TYPE_OPTIONS,
                        row_draft.kind.index(),
                        false,
                        "Server type",
                    ) && kind_index != row_draft.kind.index()
                    {
                        row_draft.kind = DnsKind::from_index(kind_index);
                        draft.dirty = true;
                    }
                    let address =
                        inputs::text_input(ui, &mut row_draft.address, "IP address", 130.0);
                    if address.changed() {
                        draft.dirty = true;
                    }
                    let port = inputs::text_input(ui, &mut row_draft.port, "Port", 58.0);
                    if port.changed() {
                        draft.dirty = true;
                    }
                    if row_draft.kind.needs_server_name() {
                        let name = inputs::text_input(
                            ui,
                            &mut row_draft.server_name,
                            "Server name",
                            110.0,
                        );
                        if name.changed() {
                            draft.dirty = true;
                        }
                    }
                    if row_draft.kind.uses_query_path() {
                        let path = inputs::text_input(ui, &mut row_draft.query_path, "Path", 90.0);
                        if path.changed() {
                            draft.dirty = true;
                        }
                    }
                    let remove = buttons::small_button(ui, "Remove", ButtonStyle::Ghost);
                    if remove.clicked() {
                        actions.push(Action::RemoveDnsRow(index));
                    }
                });
            });
        }

        block(ui, width, |ui| {
            let mut clicked = false;
            ui.add_enabled_ui(draft.rows.len() < MAX_DNS_SERVERS, |ui| {
                if buttons::small_button(ui, "Add server", ButtonStyle::Secondary).clicked() {
                    clicked = true;
                }
            });
            if clicked {
                actions.push(Action::AddDnsRow);
            }
        });

        let dns_error = ui_state.dns_error.clone();
        apply_row(
            ui,
            width,
            dns_error.as_deref(),
            draft.dirty,
            busy,
            "Apply DNS",
            Action::RevertDns,
            || match build_dns_settings(draft) {
                Ok(settings) => Some(Action::ApplyDns(settings)),
                Err(text) => {
                    ui_state.dns_error = Some(text);
                    None
                }
            },
            actions,
        );
    });
}

/// Privacy card: network statistics sharing and gateway-location filtering.
fn privacy_card(ui: &mut Ui, width: f32, snapshot: &Snapshot, actions: &mut Vec<Action>) {
    let config = &snapshot.config;
    card(ui, "Privacy", width, |ui| {
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Network statistics");
                row_desc(
                    ui,
                    "Send anonymous usage statistics to help improve the network.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.network_stats.enabled,
                    "Network statistics",
                    "Send anonymous usage statistics to help improve the network.",
                ) {
                    actions.push(Action::SetNetworkStats(value));
                }
            },
        );
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Statistics when disconnected");
                row_desc(ui, "Keep sending anonymous statistics while disconnected.");
            },
            |ui| {
                if config.network_stats.enabled
                    && let Some(value) = toggle_control(
                        ui,
                        config.network_stats.allow_disconnected,
                        "Statistics when disconnected",
                        "Keep sending anonymous statistics while disconnected. \
                         Requires Network statistics to be on.",
                    )
                {
                    actions.push(Action::SetStatsDisconnected(value));
                } else if !config.network_stats.enabled {
                    let mut current = config.network_stats.allow_disconnected;
                    let response = ui
                        .scope_builder(UiBuilder::new().disabled(), |ui| {
                            toggles::toggle(ui, &mut current)
                        })
                        .inner;
                    let _ = tooltips::attach_titled_tooltip(
                        response,
                        "Statistics when disconnected",
                        "Turn on Network statistics first.",
                    );
                }
            },
        );
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Gateway geo-location filter");
                row_desc(
                    ui,
                    "Use your country for gateway location filtering. Turn off if you \
                     do not want to share your country.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config
                        .gateway_selection_algorithm_config
                        .enable_geo_location,
                    "Gateway geo-location filter",
                    "Use your country for gateway location filtering.",
                ) {
                    actions.push(Action::SetGeoLocationFilter(value));
                }
            },
        );
        row(
            ui,
            width,
            170.0,
            |ui| {
                row_label(ui, "Statistics identity");
                row_desc(
                    ui,
                    "Reset the anonymous statistics seed so future statistics \
                     use a new identity.",
                );
            },
            |ui| {
                if snapshot.confirm_stats_reset {
                    if buttons::small_button(ui, "Confirm reset", ButtonStyle::Danger).clicked() {
                        actions.push(Action::ResetStatsSeed);
                    }
                    if buttons::small_button(ui, "Cancel", ButtonStyle::Secondary).clicked() {
                        actions.push(Action::CancelStatsReset);
                    }
                } else if buttons::small_button(ui, "Reset identity", ButtonStyle::Secondary)
                    .clicked()
                {
                    actions.push(Action::StartStatsReset);
                }
            },
        );
    });
}

/// Split tunneling card (hidden until the service reports support).
fn split_tunnel_card(
    ui: &mut Ui,
    width: f32,
    snapshot: &Snapshot,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    let config = &snapshot.config;
    let busy = snapshot.split_busy;
    let app_paths: Vec<String> = config
        .split_tunnel
        .apps
        .iter()
        .map(|app| app.path.clone())
        .collect();
    card(ui, "Split tunneling", width, |ui| {
        let Some(draft) = ui_state.split_draft.as_mut() else {
            return;
        };

        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Split tunneling");
                row_desc(ui, "Applications apply immediately when added or removed.");
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.split_tunnel.enabled,
                    "Split tunneling",
                    "Let listed applications bypass the VPN tunnel.",
                ) {
                    actions.push(Action::SetSplitTunnelEnabled(value));
                }
            },
        );

        // App rows: thumbnail + name/path on the left, Remove right-aligned
        // in the same column as the toggle above and the Add app button.
        let remove_w = small_btn_width(ui, "Remove");
        for path in &app_paths {
            let clean = path.trim().trim_matches('"').to_owned();
            let name = std::path::Path::new(&clean)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| clean.clone());
            let path = path.clone();
            row(
                ui,
                width,
                remove_w,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                        ui_state
                            .split_icons
                            .paint(ui.ctx(), ui.painter(), rect, &clean);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(RichText::new(&name).size(13.0).strong().color(theme::TEXT));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&path)
                                        .size(11.5)
                                        .monospace()
                                        .color(theme::TEXT_DIM),
                                )
                                .selectable(true)
                                .truncate(),
                            );
                        });
                    });
                },
                |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        if buttons::small_button(ui, "Remove", ButtonStyle::Ghost).clicked() {
                            actions.push(Action::RemoveSplitApp(path.clone()));
                        }
                    });
                },
            );
        }

        let input_w = 190.0_f32;
        let add_w = small_btn_width(ui, "Add app");
        field_row(
            ui,
            width,
            "Add application",
            "Full path to an executable that should bypass the tunnel.",
            input_w + 8.0 + add_w,
            |ui| {
                // Force left-to-right: field_row's right-aligned column
                // otherwise flips this row's children (button before input).
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let input = inputs::text_input(
                        ui,
                        &mut draft.new_app,
                        "C:\\path\\to\\app.exe",
                        input_w,
                    );
                    if input.changed() {
                        draft.dirty = true;
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        if buttons::small_button(ui, "Add app", ButtonStyle::Secondary).clicked() {
                            actions.push(Action::AddSplitApp);
                        }
                    });
                });
            },
        );

        if let Some(text) = ui_state.split_error.clone() {
            block(ui, width, |ui| {
                ui.label(RichText::new(text).size(12.5).color(theme::DANGER));
            });
        }
    });
}

/// Collapsed-by-default Advanced card: netstack, gateway independence,
/// censorship fronting and bridge transport, mixnet tuning (Mixnet mode only)
/// and geo exclusion.
fn advanced_card(
    ui: &mut Ui,
    width: f32,
    snapshot: &Snapshot,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    let config = &snapshot.config;
    let searching = !snapshot.search_query.trim().is_empty();
    let expanded = snapshot.advanced_open || searching;
    card(ui, "Advanced", width, |ui| {
        // Header aligned with the rows below: same CARD_PAD_X inset, chevron
        // inside the pad, label after it (not in the border gutter).
        let (header_rect, header_resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
        let painter = ui.painter();
        paint_chevron(
            painter,
            pos2(
                header_rect.left() + CARD_PAD_X + 8.0,
                header_rect.center().y,
            ),
            16.0,
            theme::TEXT_DIM,
            expanded,
        );
        painter.text(
            pos2(
                header_rect.left() + CARD_PAD_X + 26.0,
                header_rect.center().y,
            ),
            egui::Align2::LEFT_CENTER,
            "Advanced network settings",
            theme::font(13.5),
            theme::TEXT,
        );
        if header_resp.clicked() {
            if searching {
                // Force-expanded by the search: clicking the header clears
                // the query (visible effect) instead of toggling state that
                // would only take effect once the query is cleared.
                ui_state.search_query.clear();
            } else {
                actions.push(Action::ToggleAdvanced);
            }
        }

        if !expanded {
            // Match the 13px bottom pad of a normal last row so the collapsed
            // card border does not hug the header text.
            ui.add_space(13.0);
            return;
        }

        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Netstack");
                row_desc(ui, "Handle network traffic in userspace (netstack).");
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.netstack,
                    "Netstack",
                    "Handle network traffic in userspace.",
                ) {
                    actions.push(Action::SetNetstack(value));
                }
            },
        );
        // SOCKS5 proxy: daemon-side service outside VpnServiceConfig.
        // Enabling listens on 127.0.0.1:1080 routed via the configured exit.
        {
            let status = snapshot.socks5_status.as_ref();
            // Optimistic while the enable/disable RPC is in flight; an
            // Error state still renders off (not "on").
            let reported = status
                .is_some_and(|s| matches!(s.state, Socks5State::Idle | Socks5State::Connected));
            let enabled = snapshot.socks5_desired.unwrap_or(reported);
            let desc = match status {
                None if snapshot.socks5_desired.is_some() => {
                    "Local SOCKS5 proxy (127.0.0.1:1080 via your exit). Applying…".to_owned()
                }
                None => {
                    "Local SOCKS5 proxy (127.0.0.1:1080 via your exit). Loading status…".to_owned()
                }
                Some(s) => {
                    let addr = s
                        .socks5_settings
                        .listen_address
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "127.0.0.1:1080".to_owned());
                    format!(
                        "Local SOCKS5 proxy at {addr}: {} ({} active connections).",
                        s.state, s.active_connections
                    )
                }
            };
            row(
                ui,
                width,
                40.0,
                |ui| {
                    row_label(ui, "SOCKS5 proxy");
                    row_desc(ui, &desc);
                    if let Some(s) = status
                        && let Some(err) = &s.error_message
                    {
                        ui.add_space(4.0);
                        ui.label(RichText::new(err.clone()).size(12.0).color(theme::WARN));
                    }
                },
                |ui| {
                    if let Some(value) = toggle_control(
                        ui,
                        enabled,
                        "SOCKS5 proxy",
                        "Run a local SOCKS5 proxy via the configured exit.",
                    ) {
                        actions.push(Action::SetSocks5Enabled(value));
                    }
                },
            );
        }
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Gateway independence");
                row_desc(
                    ui,
                    "Prefer entry and exit gateways from different families, networks \
                     and subnets.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.gateway_independence.active(),
                    "Gateway independence",
                    "Prefer entry and exit gateways from different families, networks and subnets.",
                ) {
                    actions.push(Action::SetGatewayIndependence(value));
                }
            },
        );
        row(
            ui,
            width,
            40.0,
            |ui| {
                row_label(ui, "Independence notifications");
                row_desc(
                    ui,
                    "Notify when gateways share a family, network or subnet.",
                );
            },
            |ui| {
                if let Some(value) = toggle_control(
                    ui,
                    config.gateway_independence.enable_notifications,
                    "Independence notifications",
                    "Notify when gateways share a family, network or subnet.",
                ) {
                    actions.push(Action::SetIndependenceNotifications(value));
                }
            },
        );

        let ctrl_w = segmented_width(ui, &FRONTING_OPTIONS);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "Domain fronting");
                row_desc(
                    ui,
                    "Camouflage entry traffic as HTTPS when bridges are used.",
                );
            },
            |ui| {
                if let Some(index) = segmented_control(
                    ui,
                    "settings-fronting",
                    &FRONTING_OPTIONS,
                    fronting_index(config.fronting_mode),
                    false,
                    "Camouflage entry traffic as HTTPS when bridges are used.",
                ) {
                    let picked = fronting_from_index(index);
                    if picked != config.fronting_mode {
                        actions.push(Action::SetFronting(picked));
                    }
                }
            },
        );

        let ctrl_w = segmented_width(ui, &TRANSPORT_OPTIONS);
        row(
            ui,
            width,
            ctrl_w,
            |ui| {
                row_label(ui, "Bridge transport");
                row_desc(
                    ui,
                    "Pin bridge connections to one transport; Automatic keeps the \
                     QUIC-first fallback order.",
                );
            },
            |ui| {
                if let Some(index) = segmented_control(
                    ui,
                    "settings-transport",
                    &TRANSPORT_OPTIONS,
                    transport_index(config.transport_preference),
                    false,
                    "Pin bridge connections to one transport.",
                ) {
                    let picked = transport_from_index(index);
                    if picked != config.transport_preference {
                        actions.push(Action::SetTransportPref(picked));
                    }
                }
            },
        );

        if VpnMode::from_config(config) == VpnMode::Mixnet {
            mixnet_editor(
                ui,
                width,
                snapshot.chain == Some(ChainKind::Mixnet),
                ui_state,
                actions,
            );
        }

        geo_editor(
            ui,
            width,
            snapshot.chain == Some(ChainKind::GeoExclusion),
            ui_state,
            actions,
        );
    });
}

/// Mixnet tuning editor (Advanced > Mixnet mode only): packet timing and
/// performance floors. Numeric fields stay text until Apply parses them, so
/// partial input never triggers a send.
fn mixnet_editor(
    ui: &mut Ui,
    width: f32,
    busy: bool,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    let Some(draft) = ui_state.mixnet_draft.as_mut() else {
        return;
    };

    field_row(
        ui,
        width,
        "Loop cover packets",
        "Packets per minute for loop cover traffic (0–200, empty = default).",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.poisson, "Default", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Average packet delay",
        "Extra delay per packet in ms (0–200, empty = default).",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.avg_packet_delay, "Default", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Message sending delay",
        "Average mixing delay in ms (5–50, empty = default).",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.message_delay, "Default", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Disable Poisson process",
        "Stop the Poisson-rate loop cover stream.",
        40.0,
        |ui| {
            let mut value = draft.disable_poisson_rate;
            if toggles::toggle(ui, &mut value).changed() {
                draft.disable_poisson_rate = value;
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Disable cover traffic",
        "Stop background cover traffic.",
        40.0,
        |ui| {
            let mut value = draft.disable_cover_traffic;
            if toggles::toggle(ui, &mut value).changed() {
                draft.disable_cover_traffic = value;
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Minimum mixnode performance",
        "0–100, empty = no floor.",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.min_mixnode, "No floor", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Minimum gateway performance",
        "0–100, empty = no floor.",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.min_gateway, "No floor", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );

    let mixnet_error = ui_state.mixnet_error.clone();
    apply_row(
        ui,
        width,
        mixnet_error.as_deref(),
        draft.dirty,
        busy,
        "Apply tuning",
        Action::RevertMixnet,
        || match build_mixnet_config(draft) {
            Ok(traffic) => Some(Action::ApplyMixnet(traffic)),
            Err(text) => {
                ui_state.mixnet_error = Some(text);
                None
            }
        },
        actions,
    );
}

/// Geo exclusion editor (Advanced): exclude countries from gateway selection
/// via a local exclusion service port.
fn geo_editor(
    ui: &mut Ui,
    width: f32,
    busy: bool,
    ui_state: &mut SettingsUiState,
    actions: &mut Vec<Action>,
) {
    let Some(draft) = ui_state.geo_draft.as_mut() else {
        return;
    };

    field_row(
        ui,
        width,
        "Geo exclusion",
        "Exclude gateways from listed countries.",
        40.0,
        |ui| {
            let mut value = draft.enabled;
            if toggles::toggle(ui, &mut value).changed() {
                draft.enabled = value;
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Exclusion service port",
        "Local SOCKS5 listen port for the exclusion service.",
        90.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.port, "Port", 90.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );
    field_row(
        ui,
        width,
        "Excluded countries",
        "Two-letter country codes, comma separated (e.g. US, DE).",
        180.0,
        |ui| {
            let input = inputs::text_input(ui, &mut draft.countries, "US, DE", 180.0);
            if input.changed() {
                draft.dirty = true;
            }
        },
    );

    let geo_error = ui_state.geo_error.clone();
    apply_row(
        ui,
        width,
        geo_error.as_deref(),
        draft.dirty,
        busy,
        "Apply exclusion",
        Action::RevertGeo,
        || match build_geo_settings(draft) {
            Ok(settings) => Some(Action::ApplyGeo(settings)),
            Err(text) => {
                ui_state.geo_error = Some(text);
                None
            }
        },
        actions,
    );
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

/// Settings search predicate: case-insensitive, and every
/// whitespace-separated query token must be a substring of `haystack`.
/// An empty (or whitespace-only) query matches everything.
fn search_matches(query: &str, haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query
        .split_whitespace()
        .all(|token| haystack.contains(&token.to_lowercase()))
}

/// Horizontal offset that centers a `width` column inside `avail_w`
/// (legacy `.container { margin: 0 auto }`); 0 when the column fills or
/// overflows the available width.
fn grid_offset_x(avail_w: f32, width: f32) -> f32 {
    ((avail_w - width) * 0.5).max(0.0)
}

/// Parses an optional port number: empty (or 0) means "default port".
fn parse_optional_port(text: &str, label: &str) -> Result<Option<u16>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let port = trimmed
        .parse::<u16>()
        .map_err(|_| format!("{label}: enter a port number between 0 and 65535."))?;
    Ok((port != 0).then_some(port))
}

/// Parses a required port number (geo exclusion service port; 0 = automatic).
fn parse_required_port(text: &str, label: &str) -> Result<u16, String> {
    text.trim()
        .parse::<u16>()
        .map_err(|_| format!("{label}: enter a port number between 0 and 65535."))
}

/// Parses an optional number in `min..=max` (empty = default).
fn parse_opt_u32_range(text: &str, label: &str, min: u32, max: u32) -> Result<Option<u32>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value = trimmed
        .parse::<u32>()
        .map_err(|_| format!("{label}: enter a number between {min} and {max}."))?;
    if (min..=max).contains(&value) {
        Ok(Some(value))
    } else {
        Err(format!("{label}: enter a number between {min} and {max}."))
    }
}

/// Parses an optional gateway performance floor (0–100, empty = no floor).
fn parse_opt_performance(text: &str, label: &str) -> Result<Option<u8>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value = trimmed
        .parse::<u8>()
        .map_err(|_| format!("{label}: enter a number between 0 and 100."))?;
    if value <= 100 {
        Ok(Some(value))
    } else {
        Err(format!("{label}: enter a number between 0 and 100."))
    }
}

/// Parses a comma/space separated list of two-letter ISO country codes.
fn parse_country_codes(text: &str) -> Result<Vec<String>, String> {
    let mut codes: Vec<String> = Vec::new();
    for part in text.split([',', ' ', ';']) {
        let code = part.trim().to_ascii_uppercase();
        if code.is_empty() {
            continue;
        }
        let valid = code.len() == 2 && code.chars().all(|c| c.is_ascii_alphabetic());
        if !valid {
            return Err(format!("\"{code}\" is not a two-letter country code."));
        }
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    Ok(codes)
}

/// Builds the daemon custom DNS settings from the draft, validating every row
/// (`Server N: ...` friendly errors) and deduplicating.
fn build_dns_settings(draft: &DnsDraft) -> Result<CustomDnsSettings, String> {
    if draft.rows.len() > MAX_DNS_SERVERS {
        return Err(format!(
            "Custom DNS supports at most {MAX_DNS_SERVERS} servers."
        ));
    }
    let mut servers = Vec::new();
    for (index, row) in draft.rows.iter().enumerate() {
        let label = format!("Server {}", index + 1);
        let server = row.build(&label)?;
        if !servers.contains(&server) {
            servers.push(server);
        }
    }
    Ok(CustomDnsSettings {
        enabled: draft.enabled,
        dns_servers: servers,
    })
}

/// Builds the mixnet traffic config from the draft, applying the daemon's
/// validation ranges client-side (poisson/avg packet delay 0–200, message
/// sending delay 5–50); out-of-range values are rejected before sending.
fn build_mixnet_config(draft: &MixnetDraft) -> Result<MixnetTrafficConfig, String> {
    Ok(MixnetTrafficConfig {
        poisson_parameter_for_loop_cover_stream: parse_opt_u32_range(
            &draft.poisson,
            "Loop cover packets",
            0,
            200,
        )?,
        average_packet_delay: parse_opt_u32_range(
            &draft.avg_packet_delay,
            "Average packet delay",
            0,
            200,
        )?,
        message_sending_average_delay: parse_opt_u32_range(
            &draft.message_delay,
            "Message sending delay",
            5,
            50,
        )?,
        disable_poisson_rate: draft.disable_poisson_rate,
        disable_background_cover_traffic: draft.disable_cover_traffic,
        min_mixnode_performance: parse_opt_performance(
            &draft.min_mixnode,
            "Minimum mixnode performance",
        )?,
        min_gateway_mixnet_performance: parse_opt_performance(
            &draft.min_gateway,
            "Minimum gateway performance",
        )?,
    })
}

/// Validates a new split tunnel app path (trimmed, non-empty, not already
/// listed — Windows paths compare case-insensitively).
fn validate_new_split_app(text: &str, existing: &[String]) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Enter the full path to an application first.".to_owned());
    }
    if existing
        .iter()
        .any(|path| path.eq_ignore_ascii_case(trimmed))
    {
        return Err("That application is already in the list.".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Builds the geo exclusion settings from the draft (port + country codes).
fn build_geo_settings(draft: &GeoDraft) -> Result<GeoExclusionSettings, String> {
    Ok(GeoExclusionSettings {
        enabled: draft.enabled,
        listen_port: parse_required_port(&draft.port, "Exclusion service port")?,
        excluded_countries: parse_country_codes(&draft.countries)?,
    })
}

fn fronting_index(mode: FrontingMode) -> usize {
    match mode {
        FrontingMode::Off => 0,
        FrontingMode::OnRetry => 1,
        FrontingMode::Always => 2,
    }
}

fn fronting_from_index(index: usize) -> FrontingMode {
    match index {
        1 => FrontingMode::OnRetry,
        2 => FrontingMode::Always,
        _ => FrontingMode::Off,
    }
}

fn transport_index(preference: Option<BridgeTransport>) -> usize {
    match preference {
        None => 0,
        Some(BridgeTransport::Quic) => 1,
        Some(BridgeTransport::Tls) => 2,
        Some(BridgeTransport::Ssh) => 3,
    }
}

fn transport_from_index(index: usize) -> Option<BridgeTransport> {
    match index {
        1 => Some(BridgeTransport::Quic),
        2 => Some(BridgeTransport::Tls),
        3 => Some(BridgeTransport::Ssh),
        _ => None,
    }
}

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
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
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

    #[test]
    fn grid_offset_centers_the_column() {
        assert_eq!(grid_offset_x(1200.0, 820.0), 190.0);
        assert_eq!(grid_offset_x(821.0, 820.0), 0.5);
        assert_eq!(grid_offset_x(820.0, 820.0), 0.0);
        // Narrower than the grid: no negative offset (left-hugging fallback).
        assert_eq!(grid_offset_x(400.0, 820.0), 0.0);
    }

    #[test]
    fn optional_port_parsing_matches_daemon_normalization() {
        assert_eq!(parse_optional_port("", "Port"), Ok(None));
        assert_eq!(parse_optional_port("  ", "Port"), Ok(None));
        assert_eq!(parse_optional_port("0", "Port"), Ok(None));
        assert_eq!(parse_optional_port("53", "Port"), Ok(Some(53)));
        assert!(parse_optional_port("abc", "Port").is_err());
        assert!(parse_optional_port("70000", "Port").is_err());
        assert_eq!(parse_required_port("5900", "Port"), Ok(5900));
        assert_eq!(parse_required_port("0", "Port"), Ok(0));
        assert!(parse_required_port("", "Port").is_err());
    }

    #[test]
    fn dns_rows_map_every_server_kind() {
        let plain = DnsServer::Plain {
            address: "1.1.1.1".parse().unwrap(),
            port: Some(53),
            ip_proto: nym_vpn_lib_types::PlainDnsProtocol::Udp,
        };
        let row = DnsRowDraft::from_server(&plain);
        assert_eq!(row.kind, DnsKind::Plain);
        assert_eq!(row.address, "1.1.1.1");
        assert_eq!(row.port, "53");
        assert_eq!(row.server_name, "");
        assert!(!row.kind.needs_server_name());
        assert_eq!(row.build("Server 1").unwrap(), plain);

        let tls = DnsServer::Tls {
            address: "9.9.9.9".parse().unwrap(),
            port: None,
            server_name: "dns.example".to_owned(),
        };
        let row = DnsRowDraft::from_server(&tls);
        assert_eq!(row.kind, DnsKind::Tls);
        assert_eq!(row.port, "");
        assert_eq!(row.server_name, "dns.example");
        assert_eq!(row.build("Server 1").unwrap(), tls);

        let https = DnsServer::Https {
            address: "8.8.8.8".parse().unwrap(),
            port: Some(443),
            server_name: "dns.google".to_owned(),
            query_path: Some("query".to_owned()),
        };
        let row = DnsRowDraft::from_server(&https);
        assert_eq!(row.kind, DnsKind::Https);
        assert!(row.kind.uses_query_path());
        // The draft keeps the raw path; build normalizes it to "/query".
        assert_eq!(row.query_path, "query");
        let built = row.build("Server 1").unwrap();
        assert_eq!(
            built,
            DnsServer::Https {
                address: "8.8.8.8".parse().unwrap(),
                port: Some(443),
                server_name: "dns.google".to_owned(),
                query_path: Some("/query".to_owned()),
            }
        );

        let quic = DnsServer::Quic {
            address: "1.0.0.1".parse().unwrap(),
            port: Some(853),
            server_name: "dns.example".to_owned(),
        };
        let row = DnsRowDraft::from_server(&quic);
        assert_eq!(row.kind, DnsKind::Quic);
        assert_eq!(row.build("Server 1").unwrap(), quic);

        // Http3 is display-only and maps onto the HTTPS editor row.
        let http3 = DnsServer::Http3 {
            address: "2.2.2.2".parse().unwrap(),
            port: None,
            server_name: "dns.example".to_owned(),
            query_path: None,
        };
        let row = DnsRowDraft::from_server(&http3);
        assert_eq!(row.kind, DnsKind::Https);
        assert_eq!(row.address, "2.2.2.2");
        assert_eq!(row.server_name, "dns.example");
    }

    #[test]
    fn dns_rows_validate_addresses_ports_and_server_names() {
        let mut row = DnsRowDraft {
            kind: DnsKind::Plain,
            address: "not-an-ip".to_owned(),
            port: String::new(),
            server_name: String::new(),
            query_path: String::new(),
        };
        assert_eq!(
            row.build("Server 1").unwrap_err(),
            "Server 1: enter a valid IP address."
        );

        row.address = "1.1.1.1".to_owned();
        row.port = "70000".to_owned();
        assert_eq!(
            row.build("Server 1").unwrap_err(),
            "Server 1: enter a port number between 0 and 65535."
        );

        row.port = String::new();
        row.kind = DnsKind::Tls;
        row.server_name = "  ".to_owned();
        assert_eq!(
            row.build("Server 1").unwrap_err(),
            "Server 1: DNS over TLS, HTTPS and QUIC needs a server name (SNI)."
        );

        row.server_name = "dns.example".to_owned();
        assert!(row.build("Server 1").is_ok());
    }

    #[test]
    fn build_dns_settings_rejects_more_than_five_rows_and_dedupes() {
        let draft = DnsDraft {
            enabled: true,
            rows: (0..6)
                .map(|i| DnsRowDraft {
                    kind: DnsKind::Plain,
                    address: format!("10.0.0.{i}"),
                    ..DnsRowDraft::default()
                })
                .collect(),
            ..DnsDraft::default()
        };
        assert_eq!(
            build_dns_settings(&draft).unwrap_err(),
            format!("Custom DNS supports at most {MAX_DNS_SERVERS} servers.")
        );

        let mut draft = draft;
        draft.rows.truncate(4);
        draft.rows.push(DnsRowDraft {
            address: "10.0.0.3".to_owned(),
            ..DnsRowDraft::default()
        });
        let settings = build_dns_settings(&draft).unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.dns_servers.len(), 4);
    }

    #[test]
    fn mixnet_ranges_mirror_daemon_validation() {
        // Pass-through: in-range values map to the daemon config, empty means
        // "keep the daemon default" (None).
        let draft = MixnetDraft {
            poisson: "0".to_owned(),
            avg_packet_delay: "200".to_owned(),
            message_delay: "50".to_owned(),
            min_mixnode: "70".to_owned(),
            min_gateway: String::new(),
            ..MixnetDraft::default()
        };
        let config = build_mixnet_config(&draft).unwrap();
        assert_eq!(config.poisson_parameter_for_loop_cover_stream, Some(0));
        assert_eq!(config.average_packet_delay, Some(200));
        assert_eq!(config.message_sending_average_delay, Some(50));
        assert_eq!(config.min_mixnode_performance, Some(70));
        assert_eq!(config.min_gateway_mixnet_performance, None);

        // Out of range: rejected client-side with the daemon's own bounds.
        for (field, value) in [
            ("poisson", "201"),
            ("avg_packet_delay", "201"),
            ("message_delay", "51"),
        ] {
            let mut draft = MixnetDraft::default();
            match field {
                "poisson" => draft.poisson = value.to_owned(),
                "avg_packet_delay" => draft.avg_packet_delay = value.to_owned(),
                _ => draft.message_delay = value.to_owned(),
            }
            let err = build_mixnet_config(&draft).unwrap_err();
            assert!(err.contains("enter a number between"), "{err}");
        }
        // Message sending delay accepts its full 5–50 window.
        let mut draft = MixnetDraft::default();
        draft.message_delay = "5".to_owned();
        assert_eq!(
            build_mixnet_config(&draft)
                .unwrap()
                .message_sending_average_delay,
            Some(5)
        );

        // Performance floors are 0–100.
        let mut draft = MixnetDraft::default();
        draft.min_mixnode = "101".to_owned();
        assert!(build_mixnet_config(&draft).is_err());
        draft.min_mixnode = "100".to_owned();
        assert!(build_mixnet_config(&draft).is_ok());
    }

    #[test]
    fn country_code_parsing_uppercases_and_dedupes() {
        assert_eq!(
            parse_country_codes("us, de ,  US").unwrap(),
            vec!["US".to_owned(), "DE".to_owned()]
        );
        assert_eq!(parse_country_codes("").unwrap(), Vec::<String>::new());
        assert!(parse_country_codes("USA").is_err());
        assert!(parse_country_codes("1A").is_err());
    }

    #[test]
    fn build_geo_and_split_drafts_validate() {
        let geo = GeoDraft {
            enabled: true,
            port: "1080".to_owned(),
            countries: "us de".to_owned(),
            ..GeoDraft::default()
        };
        let settings = build_geo_settings(&geo).unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.listen_port, 1080);
        assert_eq!(
            settings.excluded_countries,
            vec!["US".to_owned(), "DE".to_owned()]
        );

        let bad = GeoDraft {
            port: "none".to_owned(),
            ..geo.clone()
        };
        assert!(build_geo_settings(&bad).is_err());

        let existing = vec!["C:\\other.exe".to_owned()];
        assert_eq!(
            validate_new_split_app(" C:\\app.exe ", &existing).unwrap(),
            "C:\\app.exe"
        );
        assert!(validate_new_split_app("  ", &existing).is_err());
        assert!(validate_new_split_app("c:\\OTHER.exe", &existing).is_err());
    }

    #[test]
    fn fronting_and_transport_mappings_round_trip() {
        for (index, mode) in [
            (0, FrontingMode::Off),
            (1, FrontingMode::OnRetry),
            (2, FrontingMode::Always),
        ] {
            assert_eq!(fronting_index(mode), index);
            assert_eq!(fronting_from_index(index), mode);
        }
        for (index, pref) in [
            (0, None),
            (1, Some(BridgeTransport::Quic)),
            (2, Some(BridgeTransport::Tls)),
            (3, Some(BridgeTransport::Ssh)),
        ] {
            assert_eq!(transport_index(pref), index);
            assert_eq!(transport_from_index(index), pref);
        }
    }

    #[test]
    fn draft_sync_rebuilds_clean_stale_drafts_and_keeps_dirty_ones() {
        let mut config = VpnServiceConfig::default();
        config.custom_dns.enabled = true;
        let (mut app, _commands, _events) =
            crate::app::tests::test_app(VpnServiceConfig::default());
        sync_drafts(&mut app, &config, 0);
        assert!(
            app.account_ui
                .settings_ui
                .dns_draft
                .as_ref()
                .unwrap()
                .enabled
        );

        // Config event with new revision: clean draft refreshes.
        config.custom_dns.enabled = false;
        sync_drafts(&mut app, &config, 1);
        assert!(
            !app.account_ui
                .settings_ui
                .dns_draft
                .as_ref()
                .unwrap()
                .enabled
        );

        // Dirty draft keeps user edits across config events.
        let draft = app.account_ui.settings_ui.dns_draft.as_mut().unwrap();
        draft.dirty = true;
        draft.enabled = true;
        config.custom_dns.enabled = false;
        sync_drafts(&mut app, &config, 2);
        assert!(
            app.account_ui
                .settings_ui
                .dns_draft
                .as_ref()
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn search_matches_requires_every_token_case_insensitively() {
        assert!(search_matches("", "Connection vpn mode"));
        assert!(search_matches("  ", "Connection vpn mode"));
        assert!(search_matches("VPN", "Connection vpn mode"));
        assert!(search_matches("vpn mode", "Connection VPN Mode"));
        assert!(search_matches("con mode", "Connection vpn mode"));
        assert!(!search_matches("vpn dns", "Connection vpn mode"));
        assert!(!search_matches("missing", "Connection vpn mode"));
    }
}
