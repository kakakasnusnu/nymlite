//! Node, gateway and tunnel helpers shared by the Connect screen (and later
//! the Locations/Settings screens).
//!
//! Ported from the legacy frontend's `src/lib/nodes.ts`, `src/lib/map.ts` and
//! `src/screens/Connect.tsx` helpers (`statusOf`, `progressLabel`,
//! `formatDuration`, `describeRoute`, `resolveMarker`).

use std::collections::HashMap;
use std::sync::LazyLock;

use nym_vpn_lib_types::{
    Asn, AsnKind, EntryPoint, EstablishConnectionState, ExitPoint, Gateway, GatewayLightInfo,
    GatewayType, NodeIdentity, Score, TunnelState, TunnelType, VpnServiceConfig,
};

use crate::assets::COUNTRIES;
use crate::bridge::ExitClass;

// ── modes and hops ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VpnMode {
    Wg,
    Mixnet,
}

impl VpnMode {
    /// The daemon stores the mode as `enable_two_hop`: two-hop (`wg`) is on,
    /// mixnet is one-hop (`!enable_two_hop`).
    pub fn from_config(config: &VpnServiceConfig) -> Self {
        if config.enable_two_hop {
            Self::Wg
        } else {
            Self::Mixnet
        }
    }

    pub fn tunnel_type(self) -> TunnelType {
        match self {
            Self::Wg => TunnelType::Wireguard,
            Self::Mixnet => TunnelType::Mixnet,
        }
    }

    pub fn gateway_type(self, hop: Hop) -> GatewayType {
        match (self, hop) {
            (Self::Wg, _) => GatewayType::Wg,
            (Self::Mixnet, Hop::Entry) => GatewayType::MixnetEntry,
            (Self::Mixnet, Hop::Exit) => GatewayType::MixnetExit,
        }
    }

    pub fn gateway_types(self) -> Vec<GatewayType> {
        match self {
            Self::Wg => vec![GatewayType::Wg],
            Self::Mixnet => vec![GatewayType::MixnetEntry, GatewayType::MixnetExit],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hop {
    Entry,
    Exit,
}

impl Hop {
    pub fn label(self) -> &'static str {
        match self {
            Self::Entry => "Entry",
            Self::Exit => "Exit",
        }
    }

    pub fn lower(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Exit => "exit",
        }
    }
}

pub fn exit_uses_class_filter(exit: &ExitPoint) -> bool {
    matches!(
        exit,
        ExitPoint::Auto { .. } | ExitPoint::Country { .. } | ExitPoint::Region { .. }
    )
}

pub fn exit_class_from_flags(residential: bool, datacenter: bool) -> ExitClass {
    if residential {
        ExitClass::Residential
    } else if datacenter {
        ExitClass::Datacenter
    } else {
        ExitClass::Any
    }
}

pub fn exit_class_from_config(config: &VpnServiceConfig) -> ExitClass {
    exit_class_from_flags(config.residential_exit, config.datacenter_exit)
}

/// Sorted uppercase ISO country codes that have at least one exit gateway
/// eligible for the current mode and class preference. Refresh targets a
/// country exit, so the class preference always applies (like legacy
/// `refreshExit`, which filters candidates by `exitClassPref` regardless of
/// the currently selected exit node type).
pub fn refresh_exit_candidates(gateways: &[Gateway], pref: ExitClass) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    for gw in gateways {
        if !pref.is_any() {
            let matches = match pref {
                ExitClass::Residential => gateway_class(gw) == NodeClass::Residential,
                ExitClass::Datacenter => gateway_class(gw) == NodeClass::Datacenter,
                ExitClass::Any => true,
            };
            if !matches {
                continue;
            }
        }
        let Some(code) = gateway_country_code(gw) else {
            continue;
        };
        let code = code.to_ascii_uppercase();
        if !codes.iter().any(|existing| *existing == code) {
            codes.push(code);
        }
    }
    codes.sort();
    codes
}

// ── exit rotation (legacy `src/lib/exit-rotation.ts`) ──────────────────────

/// Exit countries chosen/connected within this window are skipped by Refresh.
pub const EXIT_REUSE_COOLDOWN_MS: i64 = 24 * 60 * 60 * 1000;

pub fn normalize_exit_code(code: &str) -> String {
    code.trim().to_ascii_lowercase()
}

fn exit_history_entry_valid(used_at: i64, now_ms: i64) -> bool {
    used_at <= now_ms + 60_000 && now_ms - used_at < EXIT_REUSE_COOLDOWN_MS
}

/// Drops history entries outside the 24h cooldown window.
pub fn prune_exit_history(history: &mut HashMap<String, i64>, now_ms: i64) {
    history.retain(|_, used_at| exit_history_entry_valid(*used_at, now_ms));
}

/// Records that an exit country was used at `now_ms` (uppercase/lowercase
/// input is normalized; empty codes are ignored).
pub fn record_exit_location(history: &mut HashMap<String, i64>, code: &str, now_ms: i64) {
    let key = normalize_exit_code(code);
    if key.is_empty() {
        return;
    }
    prune_exit_history(history, now_ms);
    history.insert(key, now_ms);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitPick {
    Fresh {
        code: String,
    },
    /// Every candidate is the current exit or is still on cooldown. When
    /// `retry_in_ms` is `Some`, at least one history entry will become
    /// eligible again after that delay.
    NoFresh {
        retry_in_ms: Option<i64>,
    },
}

/// Picks a random candidate that is neither the current exit location nor a
/// country used within the 24h cooldown. `random` is expected in `[0, 1)`.
pub fn pick_fresh_exit_location(
    candidates: &[String],
    current_code: Option<&str>,
    history: &HashMap<String, i64>,
    now_ms: i64,
    random: f32,
) -> ExitPick {
    let current = current_code.map(normalize_exit_code);
    let is_used = |code: &str| {
        history
            .get(&normalize_exit_code(code))
            .is_some_and(|used_at| exit_history_entry_valid(*used_at, now_ms))
    };
    let fresh: Vec<&String> = candidates
        .iter()
        .filter(|code| {
            let key = normalize_exit_code(code);
            Some(&key) != current.as_ref() && !is_used(code)
        })
        .collect();
    if !fresh.is_empty() {
        let idx =
            ((random.clamp(0.0, 0.999_999) * fresh.len() as f32) as usize).min(fresh.len() - 1);
        return ExitPick::Fresh {
            code: fresh[idx].to_ascii_uppercase(),
        };
    }

    let mut earliest: Option<i64> = None;
    for code in candidates {
        if let Some(&used_at) = history.get(&normalize_exit_code(code))
            && exit_history_entry_valid(used_at, now_ms)
        {
            let ready_at = used_at + EXIT_REUSE_COOLDOWN_MS;
            earliest = Some(earliest.map_or(ready_at, |value| value.min(ready_at)));
        }
    }
    ExitPick::NoFresh {
        retry_in_ms: earliest.map(|ready_at| (ready_at - now_ms).max(0)),
    }
}

/// Legacy `formatRelativeTime` (e.g. `2h 05m`, `3m 07s`, `12s`).
pub fn format_relative_time(ms: i64) -> String {
    let s = (ms.max(0) / 1000) as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {sec:02}s")
    } else {
        format!("{sec}s")
    }
}

// ── gateways ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeClass {
    Residential,
    Datacenter,
    Unknown,
}

impl NodeClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Residential => "Residential",
            Self::Datacenter => "Datacenter",
            Self::Unknown => "Unknown",
        }
    }
}

/// Classification comes from the gateway's ASN (ipinfo), not its physical
/// location: `residential` -> Residential, `other` -> Datacenter, missing ->
/// Unknown.
pub fn gateway_class(gw: &Gateway) -> NodeClass {
    match gw.location.as_ref().and_then(|loc| loc.asn.as_ref()) {
        Some(Asn {
            kind: AsnKind::Residential,
            ..
        }) => NodeClass::Residential,
        Some(_) => NodeClass::Datacenter,
        None => NodeClass::Unknown,
    }
}

pub fn gateway_lat_lon(gw: &Gateway) -> Option<(f64, f64)> {
    gw.location
        .as_ref()
        .map(|loc| (loc.latitude, loc.longitude))
}

pub fn gateway_city(gw: &Gateway) -> Option<&str> {
    gw.location.as_ref().map(|loc| loc.city.as_str())
}

pub fn gateway_country_code(gw: &Gateway) -> Option<&str> {
    gw.location
        .as_ref()
        .map(|loc| loc.two_letter_iso_country_code.as_str())
}

pub fn find_gateway<'a>(gateways: &'a [Gateway], id: &str) -> Option<&'a Gateway> {
    gateways.iter().find(|gw| gw.identity_key == id)
}

/// Average latitude/longitude of the gateways in a country.
pub fn country_centroid(gateways: &[Gateway], code: &str) -> Option<(f64, f64)> {
    let mut count = 0u32;
    let mut lat = 0.0f64;
    let mut lon = 0.0f64;
    for gw in gateways {
        let Some(loc) = gw.location.as_ref() else {
            continue;
        };
        if loc.two_letter_iso_country_code.eq_ignore_ascii_case(code) {
            lat += loc.latitude;
            lon += loc.longitude;
            count += 1;
        }
    }
    (count > 0).then(|| (lat / count as f64, lon / count as f64))
}

/// Legacy country naming (`nym-vpn-app/src-tauri/src/country.rs`): ISO 3166
/// alpha-2 long names via `rust_iso3166` ("United States of America"), with
/// XK/KS special-cased to Kosovo. The embedded map dataset is only a fallback
/// for codes ISO 3166-1 does not cover (e.g. Somaliland "-99").
static COUNTRY_NAMES: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut names = HashMap::with_capacity(COUNTRIES.len());
    for country in COUNTRIES {
        names.insert(country.code.to_ascii_uppercase(), country.name);
    }
    names
});

pub fn country_name(code: &str) -> String {
    let upper = code.to_ascii_uppercase();
    // XK (and its alias KS) is Kosovo — not in ISO 3166-1 but widely accepted.
    if upper == "XK" || upper == "KS" {
        return "Kosovo".to_owned();
    }
    // Short common names for codes whose ISO 3166 long form is qualified
    // ("Korea, Republic of", "Taiwan, Province of China", …). Search aliases
    // for these live in `country_aliases` so the long forms still match.
    if let Some(short) = country_short_name(&upper) {
        return short.to_owned();
    }
    if let Some(country) = rust_iso3166::from_alpha2(&upper) {
        return country.name.to_owned();
    }
    COUNTRY_NAMES
        .get(&upper)
        .map(|name| (*name).to_owned())
        .unwrap_or(upper)
}

pub fn country_short_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "KR" => "Korea",
        "TW" => "Taiwan",
        "MD" => "Moldova",
        "IR" => "Iran",
        "VE" => "Venezuela",
        "BO" => "Bolivia",
        "SY" => "Syria",
        "LA" => "Laos",
        "PS" => "Palestine",
        _ => return None,
    })
}

pub fn country_aliases(code: &str) -> &'static [&'static str] {
    match code.to_ascii_uppercase().as_str() {
        "KR" => &["south korea", "republic of korea", "korea republic"],
        "TW" => &[
            "taiwan province",
            "taiwan province of china",
            "republic of china",
        ],
        "MD" => &["moldova republic", "republic of moldova"],
        "IR" => &["iran islamic republic", "islamic republic of iran"],
        "VE" => &[
            "venezuela bolivarian republic",
            "bolivarian republic of venezuela",
        ],
        "BO" => &[
            "bolivia plurinational state",
            "plurinational state of bolivia",
        ],
        "SY" => &["syrian arab republic"],
        "LA" => &[
            "lao people's democratic republic",
            "lao peoples democratic republic",
        ],
        "PS" => &["state of palestine", "palestinian territory"],
        _ => &[],
    }
}

/// Normalizes a raw search query once so repeated gateway/country checks do
/// not re-trim or re-lowercase it per row.
pub fn normalize_query(q: &str) -> String {
    q.trim().to_lowercase()
}

pub fn count_gateways_in_country(gateways: &[Gateway], code: &str) -> usize {
    gateways
        .iter()
        .filter(|gw| gateway_country_code(gw).is_some_and(|cc| cc.eq_ignore_ascii_case(code)))
        .count()
}

// ── selected node display ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Auto,
    Random,
    Country,
    Region,
    Gateway,
    Address,
}

#[derive(Debug, Clone)]
pub struct NodeView<'a> {
    pub kind: NodeKind,
    pub title: String,
    pub detail: String,
    pub country_code: Option<String>,
    pub gateway: Option<&'a Gateway>,
}

fn plural_gateways(count: usize) -> String {
    format!(
        "{count} {}",
        if count == 1 { "gateway" } else { "gateways" }
    )
}

pub fn resolve_entry<'a>(node: &EntryPoint, gateways: &'a [Gateway]) -> NodeView<'a> {
    match node {
        EntryPoint::Auto {
            exclude_user_country,
        } => NodeView {
            kind: NodeKind::Auto,
            title: "Automatic".to_owned(),
            detail: if *exclude_user_country {
                "Outside your country".to_owned()
            } else {
                "Fastest available gateway".to_owned()
            },
            country_code: None,
            gateway: None,
        },
        EntryPoint::Random => NodeView {
            kind: NodeKind::Random,
            title: "Random".to_owned(),
            detail: "Random gateway".to_owned(),
            country_code: None,
            gateway: None,
        },
        EntryPoint::Country {
            two_letter_iso_country_code: code,
        } => country_view(code, gateways),
        EntryPoint::Region { region } => region_view(region, gateways),
        EntryPoint::Gateway { identity } => gateway_view(&identity.to_base58_string(), gateways),
    }
}

pub fn resolve_exit<'a>(node: &ExitPoint, gateways: &'a [Gateway]) -> NodeView<'a> {
    match node {
        ExitPoint::Auto {
            exclude_entry_point_country,
            exclude_user_country,
        } => {
            let detail = if *exclude_user_country && *exclude_entry_point_country {
                "Outside your country and entry country"
            } else if *exclude_user_country {
                "Outside your country"
            } else if *exclude_entry_point_country {
                "Outside the entry country"
            } else {
                "Fastest available gateway"
            };
            NodeView {
                kind: NodeKind::Auto,
                title: "Automatic".to_owned(),
                detail: detail.to_owned(),
                country_code: None,
                gateway: None,
            }
        }
        ExitPoint::Random => NodeView {
            kind: NodeKind::Random,
            title: "Random".to_owned(),
            detail: "Random gateway".to_owned(),
            country_code: None,
            gateway: None,
        },
        ExitPoint::Country {
            two_letter_iso_country_code: code,
        } => country_view(code, gateways),
        ExitPoint::Region { region } => region_view(region, gateways),
        ExitPoint::Gateway { identity } => gateway_view(&identity.to_base58_string(), gateways),
        ExitPoint::Address { address } => NodeView {
            kind: NodeKind::Address,
            title: "Private exit".to_owned(),
            detail: address.to_string(),
            country_code: None,
            gateway: None,
        },
    }
}

fn country_view<'a>(code: &str, gateways: &'a [Gateway]) -> NodeView<'a> {
    let count = count_gateways_in_country(gateways, code);
    if count > 0 {
        NodeView {
            kind: NodeKind::Country,
            title: country_name(code),
            detail: plural_gateways(count),
            country_code: Some(code.to_owned()),
            gateway: None,
        }
    } else {
        NodeView {
            kind: NodeKind::Country,
            title: code.to_uppercase(),
            detail: "Country".to_owned(),
            country_code: Some(code.to_owned()),
            gateway: None,
        }
    }
}

fn region_view<'a>(region: &str, gateways: &'a [Gateway]) -> NodeView<'a> {
    let gw = gateways
        .iter()
        .find(|gw| {
            gw.location.as_ref().is_some_and(|loc| {
                loc.two_letter_iso_country_code.eq_ignore_ascii_case("US") && loc.region == region
            })
        })
        .or_else(|| {
            gateways
                .iter()
                .find(|gw| gw.location.as_ref().is_some_and(|loc| loc.region == region))
        });
    if let Some(gw) = gw {
        let loc = gw.location.as_ref().expect("matched on location");
        NodeView {
            kind: NodeKind::Region,
            title: region.to_owned(),
            detail: format!(
                "{} · {}",
                country_name(&loc.two_letter_iso_country_code),
                loc.city
            ),
            country_code: Some(loc.two_letter_iso_country_code.clone()),
            gateway: Some(gw),
        }
    } else {
        NodeView {
            kind: NodeKind::Region,
            title: region.to_owned(),
            detail: "Region".to_owned(),
            country_code: None,
            gateway: None,
        }
    }
}

fn gateway_view<'a>(id: &str, gateways: &'a [Gateway]) -> NodeView<'a> {
    if let Some(gw) = find_gateway(gateways, id) {
        let detail = match gw.location.as_ref() {
            Some(loc) => format!(
                "{}, {}",
                loc.city,
                country_name(&loc.two_letter_iso_country_code)
            ),
            None => "Pinned gateway".to_owned(),
        };
        NodeView {
            kind: NodeKind::Gateway,
            title: gw.name.clone(),
            detail,
            country_code: gateway_country_code(gw).map(str::to_owned),
            gateway: Some(gw),
        }
    } else {
        let short: String = id.chars().take(10).collect();
        NodeView {
            kind: NodeKind::Gateway,
            title: format!("{short}…"),
            detail: "Pinned gateway".to_owned(),
            country_code: None,
            gateway: None,
        }
    }
}

// ── tunnel state helpers ────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelKind {
    Disconnected,
    Connected,
    Connecting,
    Disconnecting,
    Error,
    Offline,
}

pub fn tunnel_kind(tunnel: Option<&TunnelState>) -> TunnelKind {
    match tunnel {
        None | Some(TunnelState::Disconnected) => TunnelKind::Disconnected,
        Some(TunnelState::Connected { .. }) => TunnelKind::Connected,
        Some(TunnelState::Connecting { .. }) => TunnelKind::Connecting,
        Some(TunnelState::Disconnecting { .. }) => TunnelKind::Disconnecting,
        Some(TunnelState::Error(_)) => TunnelKind::Error,
        Some(TunnelState::Offline { .. }) => TunnelKind::Offline,
    }
}

pub struct LiveGateways<'a> {
    pub entry: Option<&'a GatewayLightInfo>,
    pub exit: Option<&'a GatewayLightInfo>,
    pub connected_at_ms: Option<i64>,
    pub exit_endpoint: Option<String>,
}

/// The legacy frontend normalises `connectedAt` from either Unix seconds
/// (daemon) or milliseconds (browser mock) into milliseconds.
pub fn normalize_connected_at_ms(value: i64) -> i64 {
    if value > 0 && value < 1_000_000_000_000 {
        value * 1000
    } else {
        value
    }
}

/// The gateways the daemon is actually using while connected or connecting.
pub fn live_gateways(tunnel: Option<&TunnelState>) -> LiveGateways<'_> {
    match tunnel {
        Some(TunnelState::Connected { connection_data }) => {
            let exit_endpoint = match &connection_data.tunnel {
                nym_vpn_lib_types::TunnelConnectionData::Wireguard(wg) => {
                    Some(wg.exit.endpoint.to_string())
                }
                nym_vpn_lib_types::TunnelConnectionData::Mixnet(mx) => Some(mx.exit_ip.to_string()),
            };
            LiveGateways {
                entry: Some(&connection_data.entry_gateway),
                exit: Some(&connection_data.exit_gateway),
                connected_at_ms: Some(normalize_connected_at_ms(
                    connection_data.connected_at.unix_timestamp(),
                )),
                exit_endpoint,
            }
        }
        Some(TunnelState::Connecting {
            connection_data: Some(data),
            ..
        }) => LiveGateways {
            entry: Some(&data.entry_gateway),
            exit: Some(&data.exit_gateway),
            connected_at_ms: None,
            exit_endpoint: None,
        },
        _ => LiveGateways {
            entry: None,
            exit: None,
            connected_at_ms: None,
            exit_endpoint: None,
        },
    }
}

pub fn progress_label(state: EstablishConnectionState) -> &'static str {
    match state {
        EstablishConnectionState::ResolvingApiAddresses => "Resolving network addresses…",
        EstablishConnectionState::AwaitingAccountReadiness => "Checking your account…",
        EstablishConnectionState::AwaitingCredentialsAvailability => {
            "Fetching connection credentials…"
        }
        EstablishConnectionState::RefreshingGateways => "Refreshing gateway list…",
        EstablishConnectionState::SelectingGateways => "Selecting gateways…",
        EstablishConnectionState::RegisteringWithGateways => "Registering with gateways…",
        EstablishConnectionState::ConnectingTunnel => "Establishing the tunnel…",
    }
}

pub fn progress_label_opt(state: Option<EstablishConnectionState>) -> &'static str {
    match state {
        Some(state) => progress_label(state),
        None => "Setting up a secure route…",
    }
}

/// Number of daemon establish stages shown by the Connect progress bar.
pub const PROGRESS_STAGE_COUNT: usize = 7;

/// Inverse of [`progress_stage_index`]: the stage at a zero-based position
/// in the establish sequence (clamped to the final stage).
pub fn progress_state_for_index(index: usize) -> EstablishConnectionState {
    match index {
        0 => EstablishConnectionState::ResolvingApiAddresses,
        1 => EstablishConnectionState::AwaitingAccountReadiness,
        2 => EstablishConnectionState::AwaitingCredentialsAvailability,
        3 => EstablishConnectionState::RefreshingGateways,
        4 => EstablishConnectionState::SelectingGateways,
        5 => EstablishConnectionState::RegisteringWithGateways,
        _ => EstablishConnectionState::ConnectingTunnel,
    }
}

/// Zero-based position of a stage in the establish sequence (for the
/// segmented progress bar). Retries can move this backwards.
pub fn progress_stage_index(state: EstablishConnectionState) -> usize {
    match state {
        EstablishConnectionState::ResolvingApiAddresses => 0,
        EstablishConnectionState::AwaitingAccountReadiness => 1,
        EstablishConnectionState::AwaitingCredentialsAvailability => 2,
        EstablishConnectionState::RefreshingGateways => 3,
        EstablishConnectionState::SelectingGateways => 4,
        EstablishConnectionState::RegisteringWithGateways => 5,
        EstablishConnectionState::ConnectingTunnel => 6,
    }
}

/// Richer connecting detail carried by `TunnelState::Connecting`: the current
/// establish stage, daemon retry attempt, and selector fallback flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectingInfo {
    pub state: EstablishConnectionState,
    pub retry_attempt: u32,
    pub entry_fallback: bool,
    pub exit_fallback: bool,
}

impl ConnectingInfo {
    pub fn any_fallback(&self) -> bool {
        self.entry_fallback || self.exit_fallback
    }
}

pub fn connecting_info(tunnel: Option<&TunnelState>) -> Option<ConnectingInfo> {
    match tunnel {
        Some(TunnelState::Connecting {
            retry_attempt,
            state,
            selector_fallback_state,
            ..
        }) => Some(ConnectingInfo {
            state: *state,
            retry_attempt: *retry_attempt,
            entry_fallback: selector_fallback_state.entry_fallback,
            exit_fallback: selector_fallback_state.exit_fallback,
        }),
        _ => None,
    }
}

/// Stage duration after which the sub-line calls out that work is still
/// ongoing (the elapsed timer alone can look frozen otherwise).
pub const CONNECTING_STUCK_HINT_MS: i64 = 30_000;

/// Final-stage dwell after which the client-side connect watchdog restarts
/// the connection (once per manual connect). The daemon's own final-stage
/// timeout before it retries on a different gateway is ~30s; restarting at
/// 20s cuts the worst hangs roughly in half.
pub const CONNECT_WATCHDOG_FINAL_STAGE_MS: i64 = 20_000;

/// Whether the connect watchdog should restart a hung first-try connection:
/// only in the final stage, only once, and never while a bridge command is
/// still in flight.
pub fn connect_watchdog_should_fire(
    state: EstablishConnectionState,
    retry_attempt: u32,
    stage_elapsed_ms: i64,
    already_fired: bool,
    busy_connect: bool,
) -> bool {
    !already_fired
        && !busy_connect
        && retry_attempt <= 1
        && state == EstablishConnectionState::ConnectingTunnel
        && stage_elapsed_ms >= CONNECT_WATCHDOG_FINAL_STAGE_MS
}

/// Minimum dwell per progress segment (~0.8s): both the segment bar and the
/// sub-line text step through all seven stages about a second apart instead
/// of jumping straight to the last, so every stage's text is actually seen
/// and reaching the final stage shortly precedes completion. The display
/// never leads the daemon's actual stage, and a connect that finishes early
/// simply leaves the schedule behind (Connected has no bar/text).
pub const PROGRESS_SEGMENT_MIN_MS: i64 = 800;

/// Stage index the progress UI should show: actual stage capped by elapsed
/// connecting time at one segment per [`PROGRESS_SEGMENT_MIN_MS`]. Retries
/// moving backwards still move the display backwards.
pub fn paced_progress_stage_index(state: EstablishConnectionState, elapsed_ms: i64) -> usize {
    let paced = (elapsed_ms.max(0) / PROGRESS_SEGMENT_MIN_MS) as usize;
    progress_stage_index(state).min(paced)
}

/// Sub-line while connecting: the displayed stage label (paced through all
/// seven stages by the caller via [`paced_progress_stage_index`], so each
/// text dwells ~0.8s instead of flashing past), daemon try count (when
/// retrying), fallback note, and a "still working" hint once one stage has
/// been running at least `CONNECTING_STUCK_HINT_MS`. Elapsed connecting time
/// is not shown; the session timer only starts once fully connected.
pub fn connecting_sub(info: ConnectingInfo, stage_elapsed_ms: i64) -> String {
    let mut text = progress_label(info.state).to_owned();
    if info.retry_attempt > 1 {
        text.push_str(&format!(" · try #{}", info.retry_attempt));
    }
    if info.any_fallback() {
        text.push_str(" · using fallback gateway");
    }
    if stage_elapsed_ms >= CONNECTING_STUCK_HINT_MS {
        text.push_str(" · Still working…");
    }
    text
}

/// Legacy `Connect.tsx` power/status text for the tunnel state.
pub fn power_label(kind: TunnelKind) -> &'static str {
    match kind {
        TunnelKind::Connected => "Connected",
        TunnelKind::Connecting => "Connecting…",
        TunnelKind::Disconnecting => "Disconnecting…",
        TunnelKind::Error => "Connection failed",
        TunnelKind::Offline => "You are offline",
        TunnelKind::Disconnected => "Disconnected",
    }
}

/// Legacy `kindDot` class for the connection card dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerDot {
    Neutral,
    Ok,
    WarnPulse,
    Err,
    Warn,
}

pub fn power_dot(kind: TunnelKind) -> PowerDot {
    match kind {
        TunnelKind::Connected => PowerDot::Ok,
        TunnelKind::Connecting | TunnelKind::Disconnecting => PowerDot::WarnPulse,
        TunnelKind::Error => PowerDot::Err,
        TunnelKind::Offline => PowerDot::Warn,
        TunnelKind::Disconnected => PowerDot::Neutral,
    }
}

/// Legacy `powerSub` text, including the connected exit endpoint suffix.
pub fn power_sub(
    kind: TunnelKind,
    mode: VpnMode,
    progress: Option<EstablishConnectionState>,
    exit_endpoint: Option<&str>,
) -> String {
    match kind {
        TunnelKind::Connected => {
            let base = match mode {
                VpnMode::Mixnet => "Protected by the Nym mixnet",
                VpnMode::Wg => "Protected by WireGuard",
            };
            match exit_endpoint {
                Some(endpoint) if !endpoint.is_empty() => {
                    format!("{base} · Exit IP {endpoint}")
                }
                _ => base.to_owned(),
            }
        }
        TunnelKind::Connecting => progress_label_opt(progress).to_owned(),
        TunnelKind::Disconnecting => "Closing the tunnel".to_owned(),
        TunnelKind::Offline => "Waiting for the network to come back".to_owned(),
        TunnelKind::Disconnected | TunnelKind::Error => "Your traffic is not protected".to_owned(),
    }
}

/// The action button becomes a red stop button while connected/connecting.
pub fn is_stop(kind: TunnelKind) -> bool {
    matches!(
        kind,
        TunnelKind::Connected | TunnelKind::Connecting | TunnelKind::Disconnecting
    )
}

/// Legacy `actionLabel`.
pub fn action_label(kind: TunnelKind, busy: bool) -> &'static str {
    let stop = is_stop(kind);
    if busy {
        return if stop {
            "Disconnecting…"
        } else {
            "Connecting…"
        };
    }
    match kind {
        TunnelKind::Connected | TunnelKind::Connecting => "Disconnect",
        TunnelKind::Disconnecting => "Disconnecting…",
        TunnelKind::Disconnected | TunnelKind::Error | TunnelKind::Offline => "Connect",
    }
}

/// Legacy `disabled={busyConnect || kind === 'disconnecting'}`.
pub fn action_enabled(kind: TunnelKind, busy: bool) -> bool {
    !busy && kind != TunnelKind::Disconnecting
}

/// What clicking the power button should do (legacy `onPower`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Connect,
    Disconnect,
    None,
}

pub fn power_action(kind: TunnelKind, busy: bool) -> PowerAction {
    if busy || kind == TunnelKind::Disconnecting {
        return PowerAction::None;
    }
    match kind {
        TunnelKind::Connected | TunnelKind::Connecting => PowerAction::Disconnect,
        TunnelKind::Disconnected | TunnelKind::Error | TunnelKind::Offline => PowerAction::Connect,
        TunnelKind::Disconnecting => PowerAction::None,
    }
}

/// Route card contents. Legacy `describeRoute` prefers the actual gateway the
/// daemon picked over the configured selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDisplay {
    pub code: Option<String>,
    pub title: String,
    pub detail: String,
}

pub fn describe_route(view: Option<&NodeView>, actual: Option<&Gateway>) -> RouteDisplay {
    if let Some(actual) = actual {
        let code = gateway_country_code(actual).map(str::to_owned);
        let country = code.as_deref().map(country_name);
        let title = match (country, gateway_city(actual)) {
            (Some(country), Some(city)) if !country.is_empty() && !city.is_empty() => {
                format!("{country}, {city}")
            }
            (Some(country), _) if !country.is_empty() => country,
            (_, Some(city)) if !city.is_empty() => city.to_owned(),
            _ => actual.name.clone(),
        };
        // Always name the actual gateway in the detail, whatever the
        // selection kind: a whole-country selection still shows which
        // gateway the daemon picked (the selection kind is conveyed by the
        // absence of Pinned/class badges, handled in the Connect snapshot).
        let _ = view;
        return RouteDisplay {
            code,
            title,
            detail: actual.name.clone(),
        };
    }
    match view {
        Some(view) => RouteDisplay {
            code: view.country_code.clone(),
            title: view.title.clone(),
            detail: view.detail.clone(),
        },
        None => RouteDisplay {
            code: None,
            title: "Loading…".to_owned(),
            detail: String::new(),
        },
    }
}

pub fn format_duration(ms: i64) -> String {
    let total = (ms.max(0) / 1000) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

// ── route markers ───────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct RouteMarker {
    pub hop: Hop,
    pub lat: f64,
    pub lon: f64,
    pub code: Option<String>,
    pub name: String,
    pub ghost: bool,
}

fn gateway_marker(hop: Hop, gw: &Gateway, ghost: bool) -> Option<RouteMarker> {
    let (lat, lon) = gateway_lat_lon(gw)?;
    let code = gateway_country_code(gw).map(str::to_owned);
    let name = code
        .as_deref()
        .map(country_name)
        .unwrap_or_else(|| gw.name.clone());
    Some(RouteMarker {
        hop,
        lat,
        lon,
        code,
        name,
        ghost,
    })
}

pub fn resolve_marker(
    hop: Hop,
    node: &NodeView<'_>,
    gateways: &[Gateway],
    actual: Option<&GatewayLightInfo>,
    recent: Option<&Gateway>,
) -> Option<RouteMarker> {
    if let Some(actual) = actual
        && let Some(gw) = find_gateway(gateways, &actual.id)
        && let Some(marker) = gateway_marker(hop, gw, false)
    {
        return Some(marker);
    }
    if matches!(node.kind, NodeKind::Gateway | NodeKind::Region)
        && let Some(gw) = node.gateway
        && let Some(marker) = gateway_marker(hop, gw, false)
    {
        return Some(marker);
    }
    if node.kind == NodeKind::Country
        && let Some(code) = node.country_code.as_deref()
        && let Some((lat, lon)) = country_centroid(gateways, code)
    {
        return Some(RouteMarker {
            hop,
            lat,
            lon,
            code: Some(code.to_owned()),
            name: node.title.clone(),
            ghost: false,
        });
    }
    if matches!(node.kind, NodeKind::Auto | NodeKind::Random)
        && let Some(gw) = recent
        && let Some(marker) = gateway_marker(hop, gw, true)
    {
        return Some(marker);
    }
    None
}

// ── locations: selection keys, filters, regions, drafts (legacy Locations.tsx) ──

pub fn country_key(code: &str) -> String {
    format!("country:{}", code.to_ascii_lowercase())
}

pub fn region_key(country_code: &str, region: &str) -> String {
    format!("region:{}:{}", country_code.to_ascii_lowercase(), region)
}

pub fn gateway_key(id: &str) -> String {
    format!("gateway:{id}")
}

/// Legacy `gatewayRegionKey`: region name, falling back to city, then "Other".
pub fn gateway_region_key(gw: &Gateway) -> String {
    let Some(loc) = gw.location.as_ref() else {
        return "Other".to_owned();
    };
    if !loc.region.is_empty() {
        loc.region.clone()
    } else if !loc.city.is_empty() {
        loc.city.clone()
    } else {
        "Other".to_owned()
    }
}

/// Native, owned counterpart of the legacy `SelectedNode` union. Both
/// `EntryPoint` and `ExitPoint` convert into it; entry `Auto` mirrors the
/// legacy tauri conversion where `exclude_entry_point_country` equals
/// `exclude_user_country`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationNode {
    Auto {
        exclude_user_country: bool,
        exclude_entry_point_country: bool,
    },
    Random,
    Country {
        code: String,
    },
    Region {
        name: String,
    },
    Gateway {
        id: String,
    },
    Address {
        display: String,
    },
}

impl LocationNode {
    pub fn default_auto() -> Self {
        Self::Auto {
            exclude_user_country: true,
            exclude_entry_point_country: true,
        }
    }

    pub fn from_entry(point: &EntryPoint) -> Self {
        match point {
            EntryPoint::Gateway { identity } => Self::Gateway {
                id: identity.to_base58_string(),
            },
            EntryPoint::Country {
                two_letter_iso_country_code: code,
            } => Self::Country { code: code.clone() },
            EntryPoint::Region { region } => Self::Region {
                name: region.clone(),
            },
            EntryPoint::Random => Self::Random,
            EntryPoint::Auto {
                exclude_user_country,
            } => Self::Auto {
                exclude_user_country: *exclude_user_country,
                exclude_entry_point_country: *exclude_user_country,
            },
        }
    }

    pub fn from_exit(point: &ExitPoint) -> Self {
        match point {
            ExitPoint::Gateway { identity } => Self::Gateway {
                id: identity.to_base58_string(),
            },
            ExitPoint::Country {
                two_letter_iso_country_code: code,
            } => Self::Country { code: code.clone() },
            ExitPoint::Region { region } => Self::Region {
                name: region.clone(),
            },
            ExitPoint::Random => Self::Random,
            ExitPoint::Auto {
                exclude_entry_point_country,
                exclude_user_country,
            } => Self::Auto {
                exclude_user_country: *exclude_user_country,
                exclude_entry_point_country: *exclude_entry_point_country,
            },
            ExitPoint::Address { address } => Self::Address {
                display: address.to_string(),
            },
        }
    }

    /// Stable identity used to compare drafts with the active node.
    pub fn key(&self) -> String {
        match self {
            Self::Random => "random".to_owned(),
            Self::Auto {
                exclude_user_country,
                exclude_entry_point_country,
            } => format!(
                "auto:{}:{}",
                u8::from(*exclude_user_country),
                u8::from(*exclude_entry_point_country)
            ),
            Self::Country { code } => country_key(code),
            // The daemon resolves Region nodes inside the US only.
            Self::Region { name } => region_key("US", name),
            Self::Gateway { id } => gateway_key(id),
            Self::Address { display } => format!("address:{display}"),
        }
    }

    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto { .. })
    }

    pub fn is_random(&self) -> bool {
        matches!(self, Self::Random)
    }

    pub fn is_gateway(&self) -> bool {
        matches!(self, Self::Gateway { .. })
    }

    pub fn is_country(&self) -> bool {
        matches!(self, Self::Country { .. })
    }

    pub fn is_region(&self) -> bool {
        matches!(self, Self::Region { .. })
    }

    pub fn exit_uses_class_filter(&self) -> bool {
        matches!(
            self,
            Self::Auto { .. } | Self::Country { .. } | Self::Region { .. }
        )
    }

    pub fn to_entry(&self) -> Result<EntryPoint, String> {
        match self {
            Self::Auto {
                exclude_user_country,
                ..
            } => Ok(EntryPoint::Auto {
                exclude_user_country: *exclude_user_country,
            }),
            Self::Random => Ok(EntryPoint::Random),
            Self::Country { code } => Ok(EntryPoint::Country {
                two_letter_iso_country_code: code.clone(),
            }),
            Self::Region { name } => Ok(EntryPoint::Region {
                region: name.clone(),
            }),
            Self::Gateway { id } => NodeIdentity::from_base58_string(id)
                .map(|identity| EntryPoint::Gateway { identity })
                .map_err(|err| err.to_string()),
            Self::Address { .. } => Err("Private exits cannot be used as entry.".to_owned()),
        }
    }

    pub fn to_exit(&self) -> Result<ExitPoint, String> {
        match self {
            Self::Auto {
                exclude_entry_point_country,
                exclude_user_country,
            } => Ok(ExitPoint::Auto {
                exclude_entry_point_country: *exclude_entry_point_country,
                exclude_user_country: *exclude_user_country,
            }),
            Self::Random => Ok(ExitPoint::Random),
            Self::Country { code } => Ok(ExitPoint::Country {
                two_letter_iso_country_code: code.clone(),
            }),
            Self::Region { name } => Ok(ExitPoint::Region {
                region: name.clone(),
            }),
            Self::Gateway { id } => NodeIdentity::from_base58_string(id)
                .map(|identity| ExitPoint::Gateway { identity })
                .map_err(|err| err.to_string()),
            Self::Address { .. } => Err("Private exits cannot be changed here.".to_owned()),
        }
    }
}

/// `pickAuto`: keep an existing automatic selection (including its exclusion
/// flags), otherwise use the legacy default (exclude both).
pub fn pick_auto_node(current: &LocationNode) -> LocationNode {
    if current.is_auto() {
        current.clone()
    } else {
        LocationNode::default_auto()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientRegionMark {
    pub gateway_id: String,
    pub country_code: String,
    pub region: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionDraft {
    pub country_code: String,
    pub name: String,
    /// True when the daemon can resolve `{ region: name }` natively (US state).
    pub native: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftState {
    pub hop: Hop,
    pub base_key: String,
    pub node: LocationNode,
    pub region: Option<RegionDraft>,
}

impl DraftState {
    pub fn selection_key(&self) -> String {
        match &self.region {
            Some(region) => region_key(&region.country_code, &region.name),
            None => self.node.key(),
        }
    }

    /// A draft is only live while the active selection it was based on remains
    /// and the draft still differs from the active selection/region origin.
    pub fn is_live(
        &self,
        hop: Hop,
        active_key: Option<&str>,
        active_region_key: Option<&str>,
    ) -> bool {
        let Some(active_key) = active_key else {
            return false;
        };
        if self.hop != hop || self.base_key != active_key {
            return false;
        }
        let key = self.selection_key();
        key != active_key && Some(key.as_str()) != active_region_key
    }
}

/// Stages a node selection. Returns `None` when the node is already active
/// (clicking the active selection clears any draft).
pub fn stage_node(
    hop: Hop,
    current: &LocationNode,
    active_key: &str,
    active_region_key: Option<&str>,
    node: LocationNode,
) -> Option<DraftState> {
    let key = node.key();
    if key == active_key || Some(key.as_str()) == active_region_key {
        return None;
    }
    Some(DraftState {
        hop,
        base_key: current.key(),
        node,
        region: None,
    })
}

pub fn stage_region(
    hop: Hop,
    current: &LocationNode,
    active_key: &str,
    active_region_key: Option<&str>,
    country_code: &str,
    name: &str,
    native: bool,
) -> Option<DraftState> {
    let key = region_key(country_code, name);
    if key == active_key || Some(key.as_str()) == active_region_key {
        return None;
    }
    Some(DraftState {
        hop,
        base_key: current.key(),
        node: LocationNode::Region {
            name: name.to_owned(),
        },
        region: Some(RegionDraft {
            country_code: country_code.to_owned(),
            name: name.to_owned(),
            native,
        }),
    })
}

/// The active region highlight key: native Region nodes use the US region key;
/// otherwise a client-side mark matches only when the current gateway is the
/// marked gateway.
pub fn active_region_key(
    current: Option<&LocationNode>,
    mark: Option<&ClientRegionMark>,
) -> Option<String> {
    if let Some(LocationNode::Region { name }) = current {
        return Some(region_key("US", name));
    }
    let current_id = match current {
        Some(LocationNode::Gateway { id }) => Some(id.as_str()),
        _ => None,
    };
    if let (Some(mark), Some(id)) = (mark, current_id)
        && mark.gateway_id == id
    {
        return Some(region_key(&mark.country_code, &mark.region));
    }
    None
}

/// Resolves a staged region into the node to apply. Native regions stay a
/// daemon `Region` selection; client-side regions pin a random gateway from
/// the region's filtered group and return the mark that remembers its origin.
pub fn resolve_region_apply_refs(
    region: &RegionDraft,
    candidates: &[&Gateway],
    random: f32,
) -> Result<(LocationNode, Option<ClientRegionMark>), String> {
    if region.native {
        return Ok((
            LocationNode::Region {
                name: region.name.clone(),
            },
            None,
        ));
    }
    let matching: Vec<&Gateway> = candidates
        .iter()
        .copied()
        .filter(|gw| gateway_region_key(gw) == region.name)
        .collect();
    if matching.is_empty() {
        return Err(region.name.clone());
    }
    let idx =
        ((random.clamp(0.0, 0.999_999) * matching.len() as f32) as usize).min(matching.len() - 1);
    let gw = matching[idx];
    Ok((
        LocationNode::Gateway {
            id: gw.identity_key.clone(),
        },
        Some(ClientRegionMark {
            gateway_id: gw.identity_key.clone(),
            country_code: region.country_code.clone(),
            region: region.name.clone(),
        }),
    ))
}

pub fn resolve_region_apply(
    region: &RegionDraft,
    candidates: &[Gateway],
    random: f32,
) -> Result<(LocationNode, Option<ClientRegionMark>), String> {
    let refs: Vec<&Gateway> = candidates.iter().collect();
    resolve_region_apply_refs(region, &refs, random)
}

pub fn matches_filter(class: NodeClass, filter: ExitClass) -> bool {
    match filter {
        ExitClass::Any => true,
        ExitClass::Residential => class == NodeClass::Residential,
        ExitClass::Datacenter => class == NodeClass::Datacenter,
    }
}

/// Legacy `gwMatches`: search gateway name, city, region, id and ASN. `q` is
/// expected to be normalized once via [`normalize_query`].
pub fn gw_matches_lower(gw: &Gateway, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let contains = |value: &str| value.to_lowercase().contains(q);
    if contains(&gw.name) || contains(&gw.identity_key) {
        return true;
    }
    if let Some(loc) = gw.location.as_ref() {
        if contains(&loc.city) || contains(&loc.region) {
            return true;
        }
        if let Some(asn) = loc.asn.as_ref()
            && (contains(&asn.name) || contains(&asn.asn))
        {
            return true;
        }
    }
    false
}

pub fn gw_matches(gw: &Gateway, q: &str) -> bool {
    gw_matches_lower(gw, &normalize_query(q))
}

pub fn country_matches_lower(name: &str, code: &str, q: &str) -> bool {
    q.is_empty()
        || name.to_lowercase().contains(q)
        || code.to_lowercase() == q
        || country_aliases(code).iter().any(|a| a.contains(q))
}

pub fn country_matches(name: &str, code: &str, q: &str) -> bool {
    country_matches_lower(name, code, &normalize_query(q))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClassCounts {
    pub residential: usize,
    pub datacenter: usize,
    pub unknown: usize,
}

pub fn class_counts(gateways: &[Gateway]) -> ClassCounts {
    let mut counts = ClassCounts::default();
    for gw in gateways {
        match gateway_class(gw) {
            NodeClass::Residential => counts.residential += 1,
            NodeClass::Datacenter => counts.datacenter += 1,
            NodeClass::Unknown => counts.unknown += 1,
        }
    }
    counts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotClass {
    Res,
    Dc,
    Mix,
    Unk,
}

pub fn dot_class(counts: ClassCounts) -> DotClass {
    if counts.residential > 0 {
        if counts.datacenter > 0 {
            DotClass::Mix
        } else {
            DotClass::Res
        }
    } else if counts.datacenter > 0 {
        DotClass::Dc
    } else {
        DotClass::Unk
    }
}

pub fn dot_size(filtered_len: usize) -> f32 {
    (8.0 + (10.0f32).min((filtered_len as f32 + 1.0).log2() * 2.4)).round()
}

/// Groups gateways by `gatewayRegionKey`, sorted by region name.
pub fn region_groups_refs<'a>(gateways: &[&'a Gateway]) -> Vec<(String, Vec<&'a Gateway>)> {
    let mut map: HashMap<String, Vec<&'a Gateway>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for gw in gateways.iter().copied() {
        let key = gateway_region_key(gw);
        if !map.contains_key(&key) {
            order.push(key.clone());
        }
        map.entry(key).or_default().push(gw);
    }
    order.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    order
        .into_iter()
        .map(|name| {
            let gws = map.remove(&name).unwrap_or_default();
            (name, gws)
        })
        .collect()
}

pub fn region_groups<'a>(gateways: &'a [Gateway]) -> Vec<(String, Vec<&'a Gateway>)> {
    let refs: Vec<&'a Gateway> = gateways.iter().collect();
    region_groups_refs(&refs)
}

/// Native region iff the country is the US, the name is not `Other`, there is
/// at least one gateway, and every gateway's actual `location.region` matches.
pub fn is_native_region(country_code: &str, name: &str, all_in_region: &[&Gateway]) -> bool {
    country_code.eq_ignore_ascii_case("US")
        && name != "Other"
        && !all_in_region.is_empty()
        && all_in_region
            .iter()
            .all(|gw| gw.location.as_ref().is_some_and(|loc| loc.region == name))
}

/// Legacy `resolveNode` for the Locations screen (accepts a `LocationNode`
/// without requiring a valid gateway identity parse).
pub fn resolve_location<'a>(node: &LocationNode, gateways: &'a [Gateway]) -> NodeView<'a> {
    match node {
        LocationNode::Auto {
            exclude_user_country,
            exclude_entry_point_country,
        } => {
            let detail = if *exclude_user_country && *exclude_entry_point_country {
                "Outside your country and entry country"
            } else if *exclude_user_country {
                "Outside your country"
            } else if *exclude_entry_point_country {
                "Outside the entry country"
            } else {
                "Fastest available gateway"
            };
            NodeView {
                kind: NodeKind::Auto,
                title: "Automatic".to_owned(),
                detail: detail.to_owned(),
                country_code: None,
                gateway: None,
            }
        }
        LocationNode::Random => NodeView {
            kind: NodeKind::Random,
            title: "Random".to_owned(),
            detail: "Random gateway".to_owned(),
            country_code: None,
            gateway: None,
        },
        LocationNode::Country { code } => country_view(code, gateways),
        LocationNode::Region { name } => region_view(name, gateways),
        LocationNode::Gateway { id } => gateway_view(id, gateways),
        LocationNode::Address { display } => NodeView {
            kind: NodeKind::Address,
            title: "Private exit".to_owned(),
            detail: display.clone(),
            country_code: None,
            gateway: None,
        },
    }
}

/// Legacy `summarizeSelection` used by the Apply bar.
pub fn summarize_selection(
    node: &LocationNode,
    view: &NodeView<'_>,
    region: Option<&RegionDraft>,
) -> (String, String) {
    if let Some(region) = region {
        return (
            format!("{} — {}", country_name(&region.country_code), region.name),
            if region.native {
                "US state".to_owned()
            } else {
                "Random gateway in this region".to_owned()
            },
        );
    }
    match node {
        LocationNode::Auto { .. } => ("Automatic".to_owned(), view.detail.clone()),
        LocationNode::Random => ("Random".to_owned(), "Any matching gateway".to_owned()),
        LocationNode::Country { .. } => (view.title.clone(), String::new()),
        LocationNode::Region { .. } => {
            let code = view.country_code.as_deref().unwrap_or("US");
            (
                format!("{} — {}", country_name(code), view.title),
                if code.eq_ignore_ascii_case("US") {
                    "US state".to_owned()
                } else {
                    "Region".to_owned()
                },
            )
        }
        LocationNode::Gateway { .. } | LocationNode::Address { .. } => match view.gateway {
            Some(gw) => {
                let detail = match gw.location.as_ref() {
                    Some(loc) => format!(
                        "{}, {}",
                        loc.city,
                        country_name(&loc.two_letter_iso_country_code)
                    ),
                    None => view.detail.clone(),
                };
                (gw.name.clone(), detail)
            }
            None => (view.title.clone(), view.detail.clone()),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyCommand {
    SetEntryPoint(EntryPoint),
    SetExitPoint(ExitPoint),
    SetExitClass(ExitClass),
}

/// Command ordering:
/// - explicit exit (gateway/random): detach node first, then clear class flags;
/// - automatic/country/region exit: set node first, then restore the saved
///   class (the class RPC can be unimplemented on some daemon builds; the
///   node must land even when the class step then fails);
/// - entry: just set the entry point.
pub fn apply_commands(
    hop: Hop,
    node: &LocationNode,
    exit_class_pref: ExitClass,
) -> Result<Vec<ApplyCommand>, String> {
    match hop {
        Hop::Entry => Ok(vec![ApplyCommand::SetEntryPoint(node.to_entry()?)]),
        Hop::Exit => {
            let explicit = node.is_gateway() || node.is_random();
            if explicit {
                Ok(vec![
                    ApplyCommand::SetExitPoint(node.to_exit()?),
                    ApplyCommand::SetExitClass(ExitClass::Any),
                ])
            } else if node.exit_uses_class_filter() {
                Ok(vec![
                    ApplyCommand::SetExitPoint(node.to_exit()?),
                    ApplyCommand::SetExitClass(exit_class_pref),
                ])
            } else {
                Ok(vec![ApplyCommand::SetExitPoint(node.to_exit()?)])
            }
        }
    }
}

pub fn gateway_score(gw: &Gateway, mixnet: bool) -> Option<Score> {
    gw.performance.as_ref().map(|perf| {
        if mixnet {
            perf.mixnet_score
        } else {
            perf.score
        }
    })
}

pub fn score_rank(score: Option<Score>) -> u8 {
    match score {
        Some(Score::High) => 3,
        Some(Score::Medium) => 2,
        Some(Score::Low) => 1,
        _ => 0,
    }
}

pub fn score_bars(score: Option<Score>) -> usize {
    match score {
        Some(Score::High) => 4,
        Some(Score::Medium) => 3,
        Some(Score::Low) => 1,
        _ => 0,
    }
}

pub fn score_label(score: Option<Score>) -> &'static str {
    match score {
        Some(Score::High) => "high",
        Some(Score::Medium) => "medium",
        Some(Score::Low) => "low",
        _ => "offline",
    }
}

#[cfg(test)]
mod tests {
    use nym_vpn_lib_types::{Asn, Location};

    use super::*;

    fn location(code: &str, lat: f64, lon: f64, city: &str, asn: Option<AsnKind>) -> Location {
        Location {
            two_letter_iso_country_code: code.to_owned(),
            latitude: lat,
            longitude: lon,
            city: city.to_owned(),
            region: String::new(),
            asn: asn.map(|kind| Asn {
                asn: "AS1".to_owned(),
                name: "Test".to_owned(),
                kind,
            }),
        }
    }

    fn gateway(id: &str, name: &str, loc: Location) -> Gateway {
        Gateway {
            identity_key: id.to_owned(),
            name: name.to_owned(),
            description: None,
            location: Some(loc),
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

    #[test]
    fn duration_format() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(59_400), "00:59");
        assert_eq!(format_duration(61_000), "01:01");
        assert_eq!(format_duration(3_661_000), "1:01:01");
    }

    #[test]
    fn class_from_asn() {
        let res = gateway(
            "a",
            "A",
            location("US", 0.0, 0.0, "NY", Some(AsnKind::Residential)),
        );
        let dc = gateway(
            "b",
            "B",
            location("DE", 0.0, 0.0, "FRA", Some(AsnKind::Other)),
        );
        let unk = gateway("c", "C", location("FR", 0.0, 0.0, "PAR", None));
        assert_eq!(gateway_class(&res), NodeClass::Residential);
        assert_eq!(gateway_class(&dc), NodeClass::Datacenter);
        assert_eq!(gateway_class(&unk), NodeClass::Unknown);
    }

    #[test]
    fn node_views_for_auto_country_gateway() {
        let gws = vec![
            gateway(
                "gw1",
                "Alpha",
                Location {
                    region: "Kansas".to_owned(),
                    ..location("US", 40.0, -100.0, "Kansas", Some(AsnKind::Other))
                },
            ),
            gateway(
                "gw2",
                "Beta",
                location("US", 42.0, -104.0, "Denver", Some(AsnKind::Other)),
            ),
            gateway(
                "gw3",
                "Gamma",
                location("FR", 48.8, 2.3, "Paris", Some(AsnKind::Residential)),
            ),
        ];

        let auto = resolve_entry(
            &EntryPoint::Auto {
                exclude_user_country: true,
            },
            &gws,
        );
        assert_eq!(auto.kind, NodeKind::Auto);
        assert_eq!(auto.title, "Automatic");
        assert_eq!(auto.detail, "Outside your country");

        let exit_auto = resolve_exit(
            &ExitPoint::Auto {
                exclude_entry_point_country: true,
                exclude_user_country: false,
            },
            &gws,
        );
        assert_eq!(exit_auto.detail, "Outside the entry country");

        let country = resolve_exit(
            &ExitPoint::Country {
                two_letter_iso_country_code: "US".into(),
            },
            &gws,
        );
        assert_eq!(country.title, "United States of America");
        assert_eq!(country.detail, "2 gateways");
        assert_eq!(country.country_code.as_deref(), Some("US"));

        // Gateway identity construction needs a valid 32-byte base58 key; the
        // lookup itself is covered directly.
        assert!(find_gateway(&gws, "gw2").is_some());
        assert_eq!(country_centroid(&gws, "US"), Some((41.0, -102.0)));

        let region = resolve_exit(
            &ExitPoint::Region {
                region: "Kansas".into(),
            },
            &gws,
        );
        assert_eq!(region.kind, NodeKind::Region);
        assert_eq!(region.detail, "United States of America · Kansas");
    }

    #[test]
    fn markers_use_actual_then_country_then_recent() {
        let gws = vec![
            gateway("gw1", "Alpha", location("US", 40.0, -100.0, "Kansas", None)),
            gateway("gw2", "Beta", location("FR", 48.8, 2.3, "Paris", None)),
        ];
        let node = resolve_exit(
            &ExitPoint::Country {
                two_letter_iso_country_code: "FR".into(),
            },
            &gws,
        );
        let marker = resolve_marker(Hop::Exit, &node, &gws, None, None).unwrap();
        assert_eq!(marker.code.as_deref(), Some("FR"));
        assert!((marker.lat - 48.8).abs() < 1e-6);
        assert!(!marker.ghost);

        let actual = GatewayLightInfo::new("gw2".into(), Some("FR".into()));
        let marker = resolve_marker(Hop::Exit, &node, &gws, Some(&actual), None).unwrap();
        assert_eq!(marker.name, "France");

        let auto = resolve_exit(&ExitPoint::Random, &gws);
        assert!(resolve_marker(Hop::Exit, &auto, &gws, None, None).is_none());
        let ghost = resolve_marker(Hop::Exit, &auto, &gws, None, Some(&gws[1])).unwrap();
        assert!(ghost.ghost);
    }

    #[test]
    fn connected_at_seconds_and_millis_normalize() {
        assert_eq!(normalize_connected_at_ms(1_750_000_000), 1_750_000_000_000);
        assert_eq!(
            normalize_connected_at_ms(1_750_000_000_000),
            1_750_000_000_000
        );
        assert_eq!(normalize_connected_at_ms(0), 0);
    }

    #[test]
    fn refresh_candidates_respect_class_filter() {
        let gws = vec![
            gateway(
                "a",
                "A",
                location("US", 40.0, -100.0, "Kansas", Some(AsnKind::Other)),
            ),
            gateway(
                "b",
                "B",
                location("FR", 48.8, 2.3, "Paris", Some(AsnKind::Residential)),
            ),
            gateway(
                "c",
                "C",
                location("DE", 50.1, 8.7, "Frankfurt", Some(AsnKind::Residential)),
            ),
        ];
        // Refresh targets a country exit, so the class preference applies
        // regardless of the currently selected exit node type.
        let dc = refresh_exit_candidates(&gws, ExitClass::Datacenter);
        assert_eq!(dc, vec!["US".to_owned()]);
        let res = refresh_exit_candidates(&gws, ExitClass::Residential);
        assert_eq!(res, vec!["DE".to_owned(), "FR".to_owned()]);
        let any = refresh_exit_candidates(&gws, ExitClass::Any);
        assert_eq!(any, vec!["DE".to_owned(), "FR".to_owned(), "US".to_owned()]);
    }

    #[test]
    fn exit_rotation_skips_current_and_cooldown() {
        let now = 1_750_000_000_000i64;
        let candidates = vec!["DE".to_owned(), "FR".to_owned(), "US".to_owned()];
        let mut history = HashMap::new();
        history.insert("de".to_owned(), now - EXIT_REUSE_COOLDOWN_MS - 1);
        record_exit_location(&mut history, "fr", now - 1_000);
        prune_exit_history(&mut history, now);
        assert!(history.contains_key("fr"));
        assert!(!history.contains_key("de"));

        // FR is on cooldown, US is current, so only DE is fresh.
        assert_eq!(
            pick_fresh_exit_location(&candidates, Some("us"), &history, now, 0.0),
            ExitPick::Fresh {
                code: "DE".to_owned()
            }
        );
        // Random choice across multiple fresh candidates.
        let no_history = HashMap::new();
        assert_eq!(
            pick_fresh_exit_location(&candidates, Some("GB"), &no_history, now, 0.99),
            ExitPick::Fresh {
                code: "US".to_owned()
            }
        );
        // All candidates on cooldown or current -> report retry delay.
        let mut all_used = HashMap::new();
        all_used.insert("de".to_owned(), now - 2_000);
        all_used.insert("fr".to_owned(), now - 1_000);
        all_used.insert("us".to_owned(), now);
        assert_eq!(
            pick_fresh_exit_location(&candidates, Some("GB"), &all_used, now, 0.0),
            ExitPick::NoFresh {
                retry_in_ms: Some(EXIT_REUSE_COOLDOWN_MS - 2_000)
            }
        );
        let mut only_current = HashMap::new();
        assert_eq!(
            pick_fresh_exit_location(&["US".to_owned()], Some("US"), &only_current, now, 0.0),
            ExitPick::NoFresh { retry_in_ms: None }
        );
        record_exit_location(&mut only_current, "US", now);
        assert_eq!(
            format_relative_time(EXIT_REUSE_COOLDOWN_MS - 1_000),
            "23h 59m"
        );
        assert_eq!(format_relative_time(187_000), "3m 07s");
        assert_eq!(format_relative_time(4_000), "4s");
    }

    #[test]
    fn mode_switch_from_two_hop_flag() {
        let mut config = VpnServiceConfig::default();
        assert_eq!(VpnMode::from_config(&config), VpnMode::Wg);
        config.enable_two_hop = false;
        assert_eq!(VpnMode::from_config(&config), VpnMode::Mixnet);
        assert_eq!(
            VpnMode::Mixnet.gateway_type(Hop::Entry),
            GatewayType::MixnetEntry
        );
        assert_eq!(VpnMode::Wg.gateway_type(Hop::Exit), GatewayType::Wg);
    }

    #[test]
    fn power_labels_and_dots_match_legacy() {
        assert_eq!(power_label(TunnelKind::Connected), "Connected");
        assert_eq!(power_label(TunnelKind::Connecting), "Connecting…");
        assert_eq!(power_label(TunnelKind::Disconnecting), "Disconnecting…");
        assert_eq!(power_label(TunnelKind::Error), "Connection failed");
        assert_eq!(power_label(TunnelKind::Offline), "You are offline");
        assert_eq!(power_label(TunnelKind::Disconnected), "Disconnected");

        assert_eq!(power_dot(TunnelKind::Connected), PowerDot::Ok);
        assert_eq!(power_dot(TunnelKind::Connecting), PowerDot::WarnPulse);
        assert_eq!(power_dot(TunnelKind::Disconnecting), PowerDot::WarnPulse);
        assert_eq!(power_dot(TunnelKind::Error), PowerDot::Err);
        assert_eq!(power_dot(TunnelKind::Offline), PowerDot::Warn);
        assert_eq!(power_dot(TunnelKind::Disconnected), PowerDot::Neutral);
    }

    #[test]
    fn connecting_sub_shows_stage_try_elapsed_fallback_and_stuck_hint() {
        let info = ConnectingInfo {
            state: EstablishConnectionState::SelectingGateways,
            retry_attempt: 1,
            entry_fallback: false,
            exit_fallback: false,
        };
        // No elapsed timer while connecting (it starts on full connection).
        assert_eq!(connecting_sub(info, 5_000), "Selecting gateways…");
        let retrying = ConnectingInfo {
            retry_attempt: 3,
            exit_fallback: true,
            ..info
        };
        assert_eq!(
            connecting_sub(retrying, 31_000),
            "Selecting gateways… · try #3 · using fallback gateway · Still working…"
        );
        // Just under the threshold: no hint.
        assert!(!connecting_sub(info, 29_999).contains("Still working"));
        assert!(connecting_sub(info, 30_000).contains("Still working"));
    }

    #[test]
    fn progress_stage_index_covers_all_seven_stages_in_order() {
        let stages = [
            EstablishConnectionState::ResolvingApiAddresses,
            EstablishConnectionState::AwaitingAccountReadiness,
            EstablishConnectionState::AwaitingCredentialsAvailability,
            EstablishConnectionState::RefreshingGateways,
            EstablishConnectionState::SelectingGateways,
            EstablishConnectionState::RegisteringWithGateways,
            EstablishConnectionState::ConnectingTunnel,
        ];
        assert_eq!(stages.len(), PROGRESS_STAGE_COUNT);
        for (index, stage) in stages.iter().enumerate() {
            assert_eq!(progress_stage_index(*stage), index);
            assert_eq!(progress_state_for_index(index), *stage);
            assert!(!progress_label(*stage).is_empty());
        }
        assert_eq!(
            progress_state_for_index(usize::MAX),
            EstablishConnectionState::ConnectingTunnel
        );
    }

    #[test]
    fn connect_watchdog_fires_once_in_final_stage_after_threshold() {
        use EstablishConnectionState::ConnectingTunnel as Last;
        let threshold = CONNECT_WATCHDOG_FINAL_STAGE_MS;
        assert!(!connect_watchdog_should_fire(
            Last,
            1,
            threshold - 1,
            false,
            false
        ));
        assert!(connect_watchdog_should_fire(
            Last, 1, threshold, false, false
        ));
        // Only the final stage, only on the first try, only once, never busy.
        assert!(!connect_watchdog_should_fire(
            EstablishConnectionState::SelectingGateways,
            1,
            threshold * 3,
            false,
            false
        ));
        assert!(!connect_watchdog_should_fire(
            Last,
            2,
            threshold * 3,
            false,
            false
        ));
        assert!(!connect_watchdog_should_fire(
            Last,
            1,
            threshold * 3,
            true,
            false
        ));
        assert!(!connect_watchdog_should_fire(
            Last,
            1,
            threshold * 3,
            false,
            true
        ));
        assert!(connect_watchdog_should_fire(
            Last, 0, threshold, false, false
        ));
    }

    #[test]
    fn paced_progress_index_dwells_about_a_second_per_segment() {
        use EstablishConnectionState::ConnectingTunnel as Last;
        // Daemon already at the final stage: bar dwells ~800ms per segment
        // instead of jumping straight there, reaching the last at ~4.8s.
        assert_eq!(paced_progress_stage_index(Last, 0), 0);
        assert_eq!(
            paced_progress_stage_index(Last, PROGRESS_SEGMENT_MIN_MS - 1),
            0
        );
        assert_eq!(paced_progress_stage_index(Last, PROGRESS_SEGMENT_MIN_MS), 1);
        assert_eq!(
            paced_progress_stage_index(Last, PROGRESS_SEGMENT_MIN_MS * 3),
            3
        );
        assert_eq!(
            paced_progress_stage_index(
                Last,
                PROGRESS_SEGMENT_MIN_MS * (PROGRESS_STAGE_COUNT as i64 - 1)
            ),
            PROGRESS_STAGE_COUNT - 1
        );
        // Never ahead of the daemon's actual stage.
        assert_eq!(
            paced_progress_stage_index(EstablishConnectionState::SelectingGateways, 60_000),
            4
        );
        // Negative elapsed clamps to the first segment.
        assert_eq!(paced_progress_stage_index(Last, -5_000), 0);
    }

    #[test]
    fn power_sub_matches_legacy() {
        assert_eq!(
            power_sub(
                TunnelKind::Connected,
                VpnMode::Mixnet,
                None,
                Some("203.0.113.7:51820")
            ),
            "Protected by the Nym mixnet · Exit IP 203.0.113.7:51820"
        );
        assert_eq!(
            power_sub(TunnelKind::Connected, VpnMode::Wg, None, None),
            "Protected by WireGuard"
        );
        assert_eq!(
            power_sub(
                TunnelKind::Connecting,
                VpnMode::Wg,
                Some(EstablishConnectionState::AwaitingCredentialsAvailability),
                None
            ),
            "Fetching connection credentials…"
        );
        assert_eq!(
            power_sub(TunnelKind::Connecting, VpnMode::Wg, None, None),
            "Setting up a secure route…"
        );
        assert_eq!(
            power_sub(TunnelKind::Disconnecting, VpnMode::Wg, None, None),
            "Closing the tunnel"
        );
        assert_eq!(
            power_sub(TunnelKind::Offline, VpnMode::Wg, None, None),
            "Waiting for the network to come back"
        );
        assert_eq!(
            power_sub(TunnelKind::Error, VpnMode::Wg, None, None),
            "Your traffic is not protected"
        );
        assert_eq!(
            power_sub(TunnelKind::Disconnected, VpnMode::Wg, None, None),
            "Your traffic is not protected"
        );
    }

    #[test]
    fn action_labels_and_power_actions() {
        assert_eq!(action_label(TunnelKind::Disconnected, false), "Connect");
        assert_eq!(action_label(TunnelKind::Connected, false), "Disconnect");
        assert_eq!(action_label(TunnelKind::Connecting, false), "Disconnect");
        assert_eq!(
            action_label(TunnelKind::Disconnecting, false),
            "Disconnecting…"
        );
        assert_eq!(action_label(TunnelKind::Disconnected, true), "Connecting…");
        assert_eq!(action_label(TunnelKind::Connected, true), "Disconnecting…");

        assert!(is_stop(TunnelKind::Connected));
        assert!(is_stop(TunnelKind::Connecting));
        assert!(is_stop(TunnelKind::Disconnecting));
        assert!(!is_stop(TunnelKind::Error));

        assert!(!action_enabled(TunnelKind::Disconnected, true));
        assert!(!action_enabled(TunnelKind::Disconnecting, false));
        assert!(action_enabled(TunnelKind::Connected, false));

        assert_eq!(power_action(TunnelKind::Error, false), PowerAction::Connect);
        assert_eq!(
            power_action(TunnelKind::Offline, false),
            PowerAction::Connect
        );
        assert_eq!(
            power_action(TunnelKind::Connecting, false),
            PowerAction::Disconnect
        );
        assert_eq!(power_action(TunnelKind::Connected, true), PowerAction::None);
        assert_eq!(
            power_action(TunnelKind::Disconnecting, false),
            PowerAction::None
        );
    }

    #[test]
    fn country_names_use_short_forms_with_search_aliases() {
        assert_eq!(country_name("KR"), "Korea");
        assert_eq!(country_name("TW"), "Taiwan");
        assert_eq!(country_name("MD"), "Moldova");
        assert_eq!(country_name("IR"), "Iran");
        assert_eq!(country_name("VE"), "Venezuela");
        assert_eq!(country_name("BO"), "Bolivia");
        assert_eq!(country_name("SY"), "Syria");
        assert_eq!(country_name("LA"), "Laos");
        assert_eq!(country_name("PS"), "Palestine");
        assert!(country_matches("Korea", "KR", "south korea"));
        assert!(country_matches("Taiwan", "TW", "taiwan province of china"));
        assert!(country_matches("Korea", "KR", "korea"));
        assert!(!country_matches("Korea", "KR", "japan"));
    }

    #[test]
    fn describe_route_prefers_actual_gateway() {
        let gws = vec![gateway(
            "gw1",
            "Glyph",
            location("US", 40.0, -100.0, "Kansas", None),
        )];
        let view = resolve_exit(
            &ExitPoint::Country {
                two_letter_iso_country_code: "US".into(),
            },
            &gws,
        );
        let configured = describe_route(Some(&view), None);
        assert_eq!(configured.code.as_deref(), Some("US"));
        assert_eq!(configured.title, "United States of America");
        assert_eq!(configured.detail, "1 gateway");

        let actual = describe_route(Some(&view), Some(&gws[0]));
        assert_eq!(actual.code.as_deref(), Some("US"));
        assert_eq!(actual.title, "United States of America, Kansas");
        // Live gateway is named in the detail even for a whole-country
        // selection (badges, not the detail, convey the selection kind).
        assert_eq!(actual.detail, "Glyph");

        let loading = describe_route(None, None);
        assert_eq!(loading.title, "Loading…");
        assert!(loading.code.is_none());
    }

    fn location_in(
        code: &str,
        lat: f64,
        lon: f64,
        city: &str,
        region: &str,
        asn: Option<AsnKind>,
    ) -> Location {
        Location {
            two_letter_iso_country_code: code.to_owned(),
            latitude: lat,
            longitude: lon,
            city: city.to_owned(),
            region: region.to_owned(),
            asn: asn.map(|kind| Asn {
                asn: "AS64500".to_owned(),
                name: "Example Net".to_owned(),
                kind,
            }),
        }
    }

    fn gateway_in(id: &str, name: &str, loc: Location) -> Gateway {
        Gateway {
            identity_key: id.to_owned(),
            name: name.to_owned(),
            description: None,
            location: Some(loc),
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

    const VALID_ID: &str = "11111111111111111111111111111111";

    #[test]
    fn location_selection_keys_and_conversions() {
        assert_eq!(LocationNode::Random.key(), "random");
        assert_eq!(
            LocationNode::from_entry(&EntryPoint::Auto {
                exclude_user_country: true
            })
            .key(),
            "auto:1:1"
        );
        assert_eq!(
            LocationNode::from_entry(&EntryPoint::Auto {
                exclude_user_country: false
            })
            .key(),
            "auto:0:0"
        );
        assert_eq!(
            LocationNode::from_exit(&ExitPoint::Auto {
                exclude_user_country: true,
                exclude_entry_point_country: false,
            })
            .key(),
            "auto:1:0"
        );
        assert_eq!(
            LocationNode::Country { code: "DE".into() }.key(),
            "country:de"
        );
        assert_eq!(
            LocationNode::Region {
                name: "Kansas".into()
            }
            .key(),
            "region:us:Kansas"
        );
        assert_eq!(
            LocationNode::Gateway { id: "abc".into() }.key(),
            "gateway:abc"
        );
        assert_eq!(LocationNode::default_auto().key(), "auto:1:1");

        // Entry Auto drops the entry-point exclusion flag like the legacy
        // tauri `TryFrom<Node> for EntryPoint`.
        assert_eq!(
            LocationNode::Auto {
                exclude_user_country: true,
                exclude_entry_point_country: true,
            }
            .to_entry()
            .unwrap(),
            EntryPoint::Auto {
                exclude_user_country: true
            }
        );
        // Exit Auto keeps both flags.
        assert_eq!(
            LocationNode::Auto {
                exclude_user_country: false,
                exclude_entry_point_country: true,
            }
            .to_exit()
            .unwrap(),
            ExitPoint::Auto {
                exclude_user_country: false,
                exclude_entry_point_country: true,
            }
        );
        let identity = NodeIdentity::from_base58_string(VALID_ID).unwrap();
        assert_eq!(
            LocationNode::Gateway {
                id: VALID_ID.to_owned()
            }
            .to_exit()
            .unwrap(),
            ExitPoint::Gateway {
                identity: identity.clone()
            }
        );
        assert_eq!(
            LocationNode::Gateway {
                id: VALID_ID.to_owned()
            }
            .to_entry()
            .unwrap(),
            EntryPoint::Gateway { identity }
        );
        assert!(
            LocationNode::Gateway {
                id: "not-base58".into()
            }
            .to_exit()
            .is_err()
        );
    }

    #[test]
    fn region_grouping_and_native_detection() {
        let us_ks = gateway_in(
            "a",
            "Alpha",
            location_in("US", 37.7, -97.3, "Wichita", "Kansas", Some(AsnKind::Other)),
        );
        let us_other = gateway_in(
            "b",
            "Beta",
            location_in("US", 40.0, -100.0, "", "", Some(AsnKind::Other)),
        );
        let us_city = gateway_in(
            "c",
            "Gamma",
            location_in("US", 39.7, -104.9, "Denver", "", Some(AsnKind::Other)),
        );
        let fr = gateway_in(
            "d",
            "Delta",
            location_in("FR", 48.8, 2.3, "Paris", "", Some(AsnKind::Residential)),
        );
        assert_eq!(gateway_region_key(&us_ks), "Kansas");
        assert_eq!(gateway_region_key(&us_other), "Other");
        assert_eq!(gateway_region_key(&us_city), "Denver");
        assert_eq!(gateway_region_key(&fr), "Paris");

        let gws = vec![us_ks.clone(), us_other.clone(), us_city.clone(), fr.clone()];
        let grouped = region_groups(&gws);
        let names: Vec<&str> = grouped.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["Denver", "Kansas", "Other", "Paris"]);
        assert_eq!(grouped[1].1.len(), 1);
        assert_eq!(grouped[1].1[0].identity_key, "a");

        let kansas = vec![&us_ks];
        assert!(is_native_region("US", "Kansas", &kansas));
        assert!(!is_native_region("US", "Kansas", &[]));
        assert!(!is_native_region("US", "Other", &[&us_other]));
        assert!(!is_native_region("FR", "Paris", &[&fr]));
        // A gateway whose key falls back to city is not a native US state.
        assert!(!is_native_region("US", "Denver", &[&us_city]));
        let mixed = vec![&us_ks, &us_city];
        assert!(!is_native_region("US", "Kansas", &mixed));
    }

    #[test]
    fn region_apply_resolves_native_or_client_gateway() {
        let native = RegionDraft {
            country_code: "US".into(),
            name: "Kansas".into(),
            native: true,
        };
        assert_eq!(
            resolve_region_apply(&native, &[], 0.0),
            Ok((
                LocationNode::Region {
                    name: "Kansas".into()
                },
                None
            ))
        );

        let gws = vec![
            gateway_in(
                "g1",
                "One",
                location_in("DE", 50.1, 8.7, "Frankfurt", "Hesse", None),
            ),
            gateway_in(
                "g2",
                "Two",
                location_in("DE", 48.1, 11.6, "Munich", "Bavaria", None),
            ),
            gateway_in(
                "g3",
                "Three",
                location_in("DE", 50.1, 8.7, "Frankfurt", "Hesse", None),
            ),
        ];
        let client = RegionDraft {
            country_code: "DE".into(),
            name: "Hesse".into(),
            native: false,
        };
        let (node, mark) = resolve_region_apply(&client, &gws, 0.0).unwrap();
        assert_eq!(node, LocationNode::Gateway { id: "g1".into() });
        assert_eq!(
            mark,
            Some(ClientRegionMark {
                gateway_id: "g1".into(),
                country_code: "DE".into(),
                region: "Hesse".into(),
            })
        );
        let (node, _) = resolve_region_apply(&client, &gws, 0.99).unwrap();
        assert_eq!(node, LocationNode::Gateway { id: "g3".into() });
        let missing = RegionDraft {
            country_code: "DE".into(),
            name: "Saxony".into(),
            native: false,
        };
        assert_eq!(
            resolve_region_apply(&missing, &gws, 0.0),
            Err("Saxony".to_owned())
        );
    }

    #[test]
    fn class_filter_and_search_rules() {
        let res = gateway_in(
            "res1",
            "Residential One",
            location_in(
                "DE",
                50.0,
                8.0,
                "Frankfurt",
                "Hesse",
                Some(AsnKind::Residential),
            ),
        );
        let dc = gateway_in(
            "dc1",
            "Datacenter One",
            location_in("US", 39.0, -98.0, "Kansas", "Kansas", Some(AsnKind::Other)),
        );
        let unk = gateway_in(
            "unk1",
            "Mystery",
            location_in("FR", 48.8, 2.3, "Paris", "", None),
        );

        assert_eq!(gateway_class(&res), NodeClass::Residential);
        assert!(matches_filter(NodeClass::Residential, ExitClass::Any));
        assert!(matches_filter(
            NodeClass::Residential,
            ExitClass::Residential
        ));
        assert!(!matches_filter(
            NodeClass::Residential,
            ExitClass::Datacenter
        ));
        assert!(!matches_filter(NodeClass::Unknown, ExitClass::Residential));
        assert!(!matches_filter(NodeClass::Unknown, ExitClass::Datacenter));

        assert!(gw_matches(&res, ""));
        assert!(gw_matches(&res, "residential"));
        assert!(gw_matches(&res, "FRANKFURT"));
        assert!(gw_matches(&res, "hesse"));
        assert!(gw_matches(&res, "res1"));
        assert!(gw_matches(&res, "example net"));
        assert!(gw_matches(&res, "as64500"));
        assert!(!gw_matches(&res, "kansas"));

        assert!(country_matches("United States", "US", ""));
        assert!(country_matches("United States", "US", "states"));
        assert!(country_matches("United States", "US", "us"));
        assert!(!country_matches("United States", "US", "zz"));
        assert!(!country_matches("France", "FR", "paris"));

        let counts = class_counts(&[res, dc, unk]);
        assert_eq!(
            counts,
            ClassCounts {
                residential: 1,
                datacenter: 1,
                unknown: 1
            }
        );
        assert_eq!(dot_class(counts), DotClass::Mix);
        assert_eq!(
            dot_class(ClassCounts {
                residential: 2,
                datacenter: 0,
                unknown: 3
            }),
            DotClass::Res
        );
        assert_eq!(
            dot_class(ClassCounts {
                residential: 0,
                datacenter: 2,
                unknown: 0
            }),
            DotClass::Dc
        );
        assert_eq!(
            dot_class(ClassCounts {
                residential: 0,
                datacenter: 0,
                unknown: 2
            }),
            DotClass::Unk
        );
        assert_eq!(dot_size(0), 8.0);
        assert!(dot_size(5) > dot_size(0));
        assert!(dot_size(1000) <= 18.0);
    }

    #[test]
    fn draft_staging_and_liveness() {
        let current = LocationNode::from_entry(&EntryPoint::Auto {
            exclude_user_country: true,
        });
        let base = current.key();
        let draft = stage_node(
            Hop::Exit,
            &current,
            &base,
            None,
            LocationNode::Country { code: "DE".into() },
        )
        .unwrap();
        assert_eq!(draft.base_key, "auto:1:1");
        assert_eq!(draft.selection_key(), "country:de");
        assert!(draft.is_live(Hop::Exit, Some("auto:1:1"), None));
        assert!(!draft.is_live(Hop::Entry, Some("auto:1:1"), None));
        assert!(!draft.is_live(Hop::Exit, Some("random"), None));
        assert!(!draft.is_live(Hop::Exit, None, None));
        assert!(!draft.is_live(Hop::Exit, Some("auto:1:1"), Some("country:de")));

        // Staging the active selection clears the draft.
        assert!(
            stage_node(
                Hop::Exit,
                &current,
                &base,
                None,
                LocationNode::from_entry(&EntryPoint::Auto {
                    exclude_user_country: true
                })
            )
            .is_none()
        );
        assert!(stage_node(Hop::Exit, &current, &base, None, LocationNode::Random).is_some());

        let region_draft =
            stage_region(Hop::Exit, &current, &base, None, "US", "Kansas", true).unwrap();
        assert_eq!(region_draft.selection_key(), "region:us:Kansas");
        assert_eq!(
            region_draft.region,
            Some(RegionDraft {
                country_code: "US".into(),
                name: "Kansas".into(),
                native: true,
            })
        );
        assert!(region_draft.is_live(Hop::Exit, Some("auto:1:1"), None));
        assert!(!region_draft.is_live(Hop::Exit, Some("auto:1:1"), Some("region:us:Kansas")));
        // Staging an active region clears the draft.
        assert!(
            stage_region(
                Hop::Exit,
                &current,
                "region:us:Kansas",
                Some("region:us:Kansas"),
                "US",
                "Kansas",
                true,
            )
            .is_none()
        );

        let custom_auto = LocationNode::Auto {
            exclude_user_country: false,
            exclude_entry_point_country: true,
        };
        assert_eq!(pick_auto_node(&custom_auto), custom_auto);
        assert_eq!(
            pick_auto_node(&LocationNode::Random),
            LocationNode::default_auto()
        );
    }

    #[test]
    fn apply_command_order_and_summary() {
        let entry_auto = LocationNode::default_auto();
        assert_eq!(
            apply_commands(Hop::Entry, &entry_auto, ExitClass::Residential).unwrap(),
            vec![ApplyCommand::SetEntryPoint(EntryPoint::Auto {
                exclude_user_country: true
            })]
        );
        assert_eq!(
            apply_commands(Hop::Exit, &LocationNode::Random, ExitClass::Residential).unwrap(),
            vec![
                ApplyCommand::SetExitPoint(ExitPoint::Random),
                ApplyCommand::SetExitClass(ExitClass::Any),
            ]
        );
        let identity = NodeIdentity::from_base58_string(VALID_ID).unwrap();
        let pinned = LocationNode::Gateway {
            id: VALID_ID.to_owned(),
        };
        assert_eq!(
            apply_commands(Hop::Exit, &pinned, ExitClass::Datacenter).unwrap(),
            vec![
                ApplyCommand::SetExitPoint(ExitPoint::Gateway { identity }),
                ApplyCommand::SetExitClass(ExitClass::Any),
            ]
        );
        let country = LocationNode::Country { code: "DE".into() };
        assert_eq!(
            apply_commands(Hop::Exit, &country, ExitClass::Residential).unwrap(),
            vec![
                ApplyCommand::SetExitPoint(ExitPoint::Country {
                    two_letter_iso_country_code: "DE".into()
                }),
                ApplyCommand::SetExitClass(ExitClass::Residential),
            ]
        );
        // Filtered exit always restores the saved class after the node, even Any.
        assert_eq!(
            apply_commands(Hop::Exit, &country, ExitClass::Any).unwrap(),
            vec![
                ApplyCommand::SetExitPoint(ExitPoint::Country {
                    two_letter_iso_country_code: "DE".into()
                }),
                ApplyCommand::SetExitClass(ExitClass::Any),
            ]
        );

        let gws = vec![
            gateway_in(
                "gw1",
                "Glyph",
                location_in("US", 40.0, -100.0, "Kansas", "Kansas", Some(AsnKind::Other)),
            ),
            gateway_in(
                "gw2",
                "Hesse One",
                location_in(
                    "DE",
                    50.1,
                    8.7,
                    "Frankfurt",
                    "Hesse",
                    Some(AsnKind::Residential),
                ),
            ),
        ];
        let auto_view = resolve_location(&entry_auto, &gws);
        assert_eq!(
            summarize_selection(&entry_auto, &auto_view, None),
            (
                "Automatic".to_owned(),
                "Outside your country and entry country".to_owned()
            )
        );
        let random_view = resolve_location(&LocationNode::Random, &gws);
        assert_eq!(
            summarize_selection(&LocationNode::Random, &random_view, None),
            ("Random".to_owned(), "Any matching gateway".to_owned())
        );
        let country_view = resolve_location(&country, &gws);
        assert_eq!(
            summarize_selection(&country, &country_view, None),
            ("Germany".to_owned(), String::new())
        );
        let gateway_view = resolve_location(&LocationNode::Gateway { id: "gw1".into() }, &gws);
        assert_eq!(
            summarize_selection(
                &LocationNode::Gateway { id: "gw1".into() },
                &gateway_view,
                None
            ),
            (
                "Glyph".to_owned(),
                "Kansas, United States of America".to_owned()
            )
        );
        let region_view = resolve_location(
            &LocationNode::Region {
                name: "Kansas".into(),
            },
            &gws,
        );
        let native_region = RegionDraft {
            country_code: "US".into(),
            name: "Kansas".into(),
            native: true,
        };
        assert_eq!(
            summarize_selection(
                &LocationNode::Region {
                    name: "Kansas".into()
                },
                &region_view,
                Some(&native_region)
            ),
            (
                "United States of America — Kansas".to_owned(),
                "US state".to_owned()
            )
        );
        let client_region = RegionDraft {
            country_code: "DE".into(),
            name: "Hesse".into(),
            native: false,
        };
        let client_view = resolve_location(
            &LocationNode::Region {
                name: "Hesse".into(),
            },
            &gws,
        );
        assert_eq!(
            summarize_selection(
                &LocationNode::Region {
                    name: "Hesse".into()
                },
                &client_view,
                Some(&client_region)
            ),
            (
                "Germany — Hesse".to_owned(),
                "Random gateway in this region".to_owned()
            )
        );
    }

    #[test]
    fn active_region_origin_and_scores() {
        let mark = ClientRegionMark {
            gateway_id: "gw1".into(),
            country_code: "DE".into(),
            region: "Hesse".into(),
        };
        assert_eq!(
            active_region_key(
                Some(&LocationNode::Region {
                    name: "Kansas".into()
                }),
                Some(&mark)
            ),
            Some("region:us:Kansas".to_owned())
        );
        assert_eq!(
            active_region_key(
                Some(&LocationNode::Gateway { id: "gw1".into() }),
                Some(&mark)
            ),
            Some("region:de:Hesse".to_owned())
        );
        assert_eq!(
            active_region_key(
                Some(&LocationNode::Gateway { id: "gw2".into() }),
                Some(&mark)
            ),
            None
        );
        assert_eq!(
            active_region_key(Some(&LocationNode::Random), Some(&mark)),
            None
        );
        assert_eq!(active_region_key(None, Some(&mark)), None);

        let mut gw = gateway_in(
            "gw1",
            "Glyph",
            location_in("US", 40.0, -100.0, "Kansas", "Kansas", Some(AsnKind::Other)),
        );
        assert_eq!(gateway_score(&gw, false), None);
        assert_eq!(score_bars(None), 0);
        assert_eq!(score_label(None), "offline");
        gw.performance = Some(nym_vpn_lib_types::Performance {
            last_updated_utc: "2026-01-01T00:00:00Z".into(),
            score: Score::High,
            mixnet_score: Score::Low,
            load: Score::Medium,
            uptime_percentage_last_24_hours: 0.995,
        });
        assert_eq!(gateway_score(&gw, false), Some(Score::High));
        assert_eq!(gateway_score(&gw, true), Some(Score::Low));
        assert_eq!(score_bars(Some(Score::High)), 4);
        assert_eq!(score_bars(Some(Score::Medium)), 3);
        assert_eq!(score_bars(Some(Score::Low)), 1);
        assert_eq!(score_bars(Some(Score::Offline)), 0);
        assert_eq!(score_label(Some(Score::High)), "high");
        assert_eq!(score_label(Some(Score::Medium)), "medium");
        assert_eq!(score_label(Some(Score::Low)), "low");
        assert_eq!(score_rank(Some(Score::High)), 3);
        assert!(score_rank(Some(Score::High)) > score_rank(Some(Score::Offline)));
    }
}
