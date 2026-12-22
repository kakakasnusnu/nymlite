//! Node, gateway and tunnel helpers shared by the Connect screen (and later
//! the Locations/Settings screens).
//!
//! Ported from the legacy frontend's `src/lib/nodes.ts`, `src/lib/map.ts` and
//! `src/screens/Connect.tsx` helpers (`statusOf`, `progressLabel`,
//! `formatDuration`, `describeRoute`, `resolveMarker`).

use std::collections::HashMap;

use nym_vpn_lib_types::{
    Asn, AsnKind, EntryPoint, EstablishConnectionState, ExitPoint, Gateway, GatewayLightInfo,
    GatewayType, TunnelState, TunnelType, VpnServiceConfig,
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

pub fn exit_class_from_config(config: &VpnServiceConfig) -> ExitClass {
    if config.residential_exit {
        ExitClass::Residential
    } else if config.datacenter_exit {
        ExitClass::Datacenter
    } else {
        ExitClass::Any
    }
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

pub fn country_name(code: &str) -> String {
    // The embedded map dataset uses long-form names ("United States of
    // America"); the daemon country list shown in the legacy UI uses the
    // short form.
    if code.eq_ignore_ascii_case("US") {
        return "United States".to_owned();
    }
    COUNTRIES
        .iter()
        .find(|country| country.code.eq_ignore_ascii_case(code))
        .map(|country| country.name.to_owned())
        .unwrap_or_else(|| code.to_uppercase())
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
        assert_eq!(country.title, "United States");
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
        assert_eq!(region.detail, "United States · Kansas");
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
        assert_eq!(configured.title, "United States");
        assert_eq!(configured.detail, "1 gateway");

        let actual = describe_route(Some(&view), Some(&gws[0]));
        assert_eq!(actual.code.as_deref(), Some("US"));
        assert_eq!(actual.title, "United States, Kansas");
        assert_eq!(actual.detail, "Glyph");

        let loading = describe_route(None, None);
        assert_eq!(loading.title, "Loading…");
        assert!(loading.code.is_none());
    }
}
