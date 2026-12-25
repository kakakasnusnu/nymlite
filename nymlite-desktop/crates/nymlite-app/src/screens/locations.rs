//! Locations screen, ported from `nym-vpn-app/src/screens/Locations.tsx`.
//!
//! Two views share the same search/filter controls and staged draft model:
//! - Map: pan/zoom world map with available-country highlighting, country
//!   dots, Automatic/Random pills, zoom controls, legend, loading/empty
//!   overlay, right-hand country panel and the staged Apply bar.
//! - List: country rows with flags, class mix chips, counts, expandable
//!   region/gateway detail and the staged Apply bar.
//!
//! Drafts are in-memory only this phase: nothing is sent to the daemon until
//! Apply is pressed. Failures restore the previous daemon config and keep the
//! draft so the user can retry or cancel.

use std::collections::{HashMap, HashSet, VecDeque};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, PointerButton,
    Pos2, Rect, ScrollArea, Sense, Shadow, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use nym_vpn_lib_types::{EntryPoint, ExitPoint, Gateway, GatewayType, Score, TunnelState};

use crate::app::{NoticeKind, NymLiteApp};
use crate::bridge::{Command, CommandOutput, ExitClass, RequestId};
use crate::flags::FlagAtlas;
use crate::icons::{Icon, paint_icon};
use crate::map::{self, MapView, World};
use crate::nodes::{
    self, ApplyCommand, ClassCounts, ClientRegionMark, DotClass, DraftState, Hop, LocationNode,
    NodeClass, VpnMode,
};
use crate::theme;
use crate::widgets;
use crate::widgets::badges::{self, BadgeTone};
use crate::widgets::buttons::{self, ButtonStyle};
use crate::widgets::{popovers, segmented, tooltips};

const HELP_TEXT: &str = "Gateway class comes from the operator's ASN (ipinfo), not the server's physical location. Residential means a residential ASN, Datacenter means hosting/other, and gateways without ASN data are shown as Unknown and excluded from both restricted filters.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Map,
    List,
}

#[derive(Debug, Clone)]
pub struct PendingApply {
    pub hop: Hop,
    pub node: LocationNode,
    pub region_mark: Option<ClientRegionMark>,
    /// Request currently in flight; the next command is only sent after it
    /// succeeds so a failure aborts the chain like legacy `selectNode`.
    pub current_id: RequestId,
    pub in_flight: ApplyCommand,
    pub remaining: VecDeque<ApplyCommand>,
    pub node_committed: bool,
    pub class_committed: bool,
    pub prev_entry: EntryPoint,
    pub prev_exit: ExitPoint,
    pub prev_residential: bool,
    pub prev_datacenter: bool,
    /// Authoritative config revision at apply-request time. Rollback is
    /// skipped only when `apply_config` bumped the revision (a newer
    /// `BridgeEvent::Config`), never for in-place optimistic UI mutations.
    pub config_revision: u64,
    pub error: Option<String>,
    /// "Apply & reconnect": after the chain succeeds, reconnect the live
    /// tunnel (or connect fresh when disconnected) so the new selection
    /// takes effect immediately.
    pub reconnect: bool,
}

#[derive(Debug, Clone)]
pub struct PendingExitClass {
    pub id: RequestId,
    /// Saved preference before the optimistic change. The pref can diverge
    /// from daemon flags (e.g. rescued across random/pinned transitions), so
    /// rollback must restore this exact value rather than derive it from flags.
    pub prev_pref: ExitClass,
    /// Preference being applied; used to reconcile with an authoritative
    /// config event during a bridge reset.
    pub desired: ExitClass,
    pub prev_residential: bool,
    pub prev_datacenter: bool,
    pub config_revision: u64,
}

/// Collapsed-region, favorite-gateway, view-mode, region-mark and exit-class
/// preferences persist across restarts in
/// `%APPDATA%/NymLite/locations-prefs.ini` (see `load_prefs`/`save_prefs`).
/// Owned by the
/// app so the screen can take it for the frame while still allowing deferred
/// app actions afterwards.
pub struct LocationsUi {
    pub query: String,
    /// Last normalized search query that auto-opened its matching country in
    /// the rail, so closing the rail does not immediately reopen it while
    /// the query is unchanged.
    search_opened_for: String,
    pub view_mode: ViewMode,
    pub draft: Option<DraftState>,
    pub applying: bool,
    pub map_view: MapView,
    pub active_code: Option<String>,
    pub last_active_code: Option<String>,
    pub collapsed_regions: HashSet<String>,
    /// Pinned gateway identity keys, prefixed with the hop (`entry:`/`exit:`).
    pub favorite_gateways: HashSet<String>,
    prefs_loaded: bool,
    pub client_regions: HashMap<Hop, ClientRegionMark>,
    pub pending_apply: Option<PendingApply>,
    pub pending_class: Option<PendingExitClass>,
    pub last_hop: Option<Hop>,
    /// Bumped when the daemon gateway list changes (or its slice identity
    /// changes) so derived country groups/counts are recomputed only then.
    gateway_generation: u64,
    last_gateway_list: Option<(usize, usize)>,
    derived: DerivedGroups,
}

impl Default for LocationsUi {
    fn default() -> Self {
        Self {
            query: String::new(),
            search_opened_for: String::new(),
            view_mode: ViewMode::Map,
            draft: None,
            applying: false,
            map_view: MapView::full(),
            active_code: None,
            last_active_code: None,
            collapsed_regions: HashSet::new(),
            favorite_gateways: HashSet::new(),
            prefs_loaded: false,
            client_regions: HashMap::new(),
            pending_apply: None,
            pending_class: None,
            last_hop: None,
            gateway_generation: 0,
            last_gateway_list: None,
            derived: DerivedGroups::default(),
        }
    }
}

pub fn collapsed_key(hop: Hop, country_code: &str, region: &str) -> String {
    format!("{}:{country_code}:{region}", hop.lower())
}

pub fn favorite_key(hop: Hop, gateway_id: &str) -> String {
    format!("{}:{gateway_id}", hop.lower())
}

fn prefs_path() -> std::path::PathBuf {
    crate::shell::window_state::data_dir().join("locations-prefs.ini")
}

fn read_pref_lines() -> Vec<String> {
    std::fs::read_to_string(prefs_path())
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn write_pref_lines(lines: &[String]) {
    let path = prefs_path();
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        crate::shell::logger::warn(&format!(
            "locations prefs: could not create {}: {e}",
            parent.display()
        ));
        return;
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if let Err(e) = std::fs::write(&path, out) {
        crate::shell::logger::warn(&format!(
            "locations prefs: could not write {}: {e}",
            path.display()
        ));
    }
}

/// Loads the persisted 24h exit-rotation history (`exit_history=CODE:MS`
/// lines in the same prefs file), pruning anything older than 24h.
pub fn load_exit_history() -> HashMap<String, i64> {
    let mut history: HashMap<String, i64> = HashMap::new();
    for line in read_pref_lines() {
        let Some(value) = line.strip_prefix("exit_history=") else {
            continue;
        };
        let Some((code, ts)) = value.rsplit_once(':') else {
            continue;
        };
        if let Ok(ts) = ts.parse::<i64>()
            && ts > 0
            && !code.is_empty()
        {
            history.insert(code.to_ascii_lowercase(), ts);
        }
    }
    let now = crate::app::NymLiteApp::now_ms();
    nodes::prune_exit_history(&mut history, now);
    history
}

/// Persists the exit-rotation history, preserving collapsed/favorite lines.
pub fn save_exit_history(history: &HashMap<String, i64>) {
    let mut lines: Vec<String> = read_pref_lines()
        .into_iter()
        .filter(|line| !line.starts_with("exit_history="))
        .collect();
    let mut entries: Vec<(&String, &i64)> = history.iter().collect();
    entries.sort();
    for (code, ts) in entries {
        lines.push(format!("exit_history={code}:{ts}"));
    }
    write_pref_lines(&lines);
}

fn exit_class_persist_value(cls: ExitClass) -> &'static str {
    match cls {
        ExitClass::Any => "any",
        ExitClass::Residential => "residential",
        ExitClass::Datacenter => "datacenter",
    }
}

fn parse_exit_class_value(value: &str) -> Option<ExitClass> {
    match value.trim() {
        "any" => Some(ExitClass::Any),
        "residential" => Some(ExitClass::Residential),
        "datacenter" => Some(ExitClass::Datacenter),
        _ => None,
    }
}

fn exit_class_from_lines(lines: &[String]) -> Option<ExitClass> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix("exit_class="))
        .last()
        .and_then(parse_exit_class_value)
}

/// Loads the persisted exit-class preference (`exit_class=` line), if any.
/// The daemon's class flags still win on the first config event whenever the
/// exit is class-governed (see `apply_config`); this restores the saved
/// browse preference for pinned/random exits.
pub fn load_exit_class_pref() -> Option<ExitClass> {
    exit_class_from_lines(&read_pref_lines())
}

fn with_exit_class_line(lines: &[String], cls: ExitClass) -> Vec<String> {
    let mut out: Vec<String> = lines
        .iter()
        .filter(|line| !line.starts_with("exit_class="))
        .cloned()
        .collect();
    out.push(format!("exit_class={}", exit_class_persist_value(cls)));
    out
}

/// Persists the exit-class preference, preserving all other pref lines.
pub fn save_exit_class_pref(cls: ExitClass) {
    write_pref_lines(&with_exit_class_line(&read_pref_lines(), cls));
}

fn reset_used_from_lines(lines: &[String]) -> bool {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix("reset_used_on_refresh="))
        .last()
        .is_some_and(|v| v.trim() == "1")
}

/// Loads the "reset used servers on Refresh" preference (`reset_used_on_refresh=1|0`).
pub fn load_reset_used_on_refresh() -> bool {
    reset_used_from_lines(&read_pref_lines())
}

fn with_reset_used_line(lines: &[String], value: bool) -> Vec<String> {
    let mut out: Vec<String> = lines
        .iter()
        .filter(|line| !line.starts_with("reset_used_on_refresh="))
        .cloned()
        .collect();
    out.push(format!(
        "reset_used_on_refresh={}",
        if value { 1 } else { 0 }
    ));
    out
}

/// Persists the reset-used preference, preserving all other pref lines.
pub fn save_reset_used_on_refresh(value: bool) {
    write_pref_lines(&with_reset_used_line(&read_pref_lines(), value));
}

/// Parses a `region_mark` value: `<hop>:<gateway_id>:<country>:<region>`.
/// Region names may contain `:` (split into at most 4 parts).
fn parse_region_mark(value: &str) -> Option<(Hop, ClientRegionMark)> {
    let mut parts = value.splitn(4, ':');
    let hop = match parts.next()? {
        "entry" => Hop::Entry,
        "exit" => Hop::Exit,
        _ => return None,
    };
    let mark = ClientRegionMark {
        gateway_id: parts.next()?.to_owned(),
        country_code: parts.next()?.to_owned(),
        region: parts.next()?.to_owned(),
    };
    if mark.gateway_id.is_empty() || mark.country_code.is_empty() {
        return None;
    }
    Some((hop, mark))
}

fn format_region_mark(hop: Hop, mark: &ClientRegionMark) -> String {
    format!(
        "{}:{}:{}:{}",
        hop.lower(),
        mark.gateway_id,
        mark.country_code,
        mark.region
    )
}

impl LocationsUi {
    /// Load persisted preferences from disk into this state.
    pub fn load_prefs(&mut self) {
        let Ok(text) = std::fs::read_to_string(prefs_path()) else {
            return;
        };
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        self.apply_pref_lines(&lines);
    }

    fn apply_pref_lines(&mut self, lines: &[String]) {
        for line in lines {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "collapsed" if !value.is_empty() => {
                    self.collapsed_regions.insert(value.to_owned());
                }
                "favorite" if !value.is_empty() => {
                    self.favorite_gateways.insert(value.to_owned());
                }
                "view_mode" => {
                    self.view_mode = match value.trim() {
                        "list" => ViewMode::List,
                        _ => ViewMode::Map,
                    };
                }
                "region_mark" => {
                    if let Some((hop, mark)) = parse_region_mark(value) {
                        self.client_regions.insert(hop, mark);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn save_prefs(&self) {
        // Preserve lines owned by other writers (app-level rotation history
        // and exit-class preference).
        let preserved: Vec<String> = read_pref_lines()
            .into_iter()
            .filter(|line| {
                line.starts_with("exit_history=")
                    || line.starts_with("exit_class=")
                    || line.starts_with("reset_used_on_refresh=")
            })
            .collect();
        write_pref_lines(&self.build_pref_lines(&preserved));
    }

    fn build_pref_lines(&self, preserved: &[String]) -> Vec<String> {
        let mut lines: Vec<String> = preserved.to_vec();
        let mut collapsed: Vec<&String> = self.collapsed_regions.iter().collect();
        collapsed.sort();
        for key in collapsed {
            lines.push(format!("collapsed={key}"));
        }
        let mut favorites: Vec<&String> = self.favorite_gateways.iter().collect();
        favorites.sort();
        for key in favorites {
            lines.push(format!("favorite={key}"));
        }
        lines.push(format!(
            "view_mode={}",
            match self.view_mode {
                ViewMode::Map => "map",
                ViewMode::List => "list",
            }
        ));
        let mut marks: Vec<String> = self
            .client_regions
            .iter()
            .map(|(hop, mark)| format!("region_mark={}", format_region_mark(*hop, mark)))
            .collect();
        marks.sort();
        lines.extend(marks);
        lines
    }

    fn invalidate_gateways(&mut self) {
        self.gateway_generation = self.gateway_generation.wrapping_add(1);
    }

    fn note_gateway_list(&mut self, gateways: &[Gateway]) {
        let signature = (gateways.as_ptr() as usize, gateways.len());
        if self.last_gateway_list != Some(signature) {
            self.last_gateway_list = Some(signature);
            self.invalidate_gateways();
        }
    }

    /// Production derivation seam used by `show`: note the current gateway
    /// slice, build the cache key from the current generation and refresh the
    /// cached groups when any input changed.
    fn prepare_derived(
        &mut self,
        derived: &mut DerivedGroups,
        gateways: &[Gateway],
        mode: VpnMode,
        hop: Hop,
        pref: ExitClass,
        query_lower: String,
    ) {
        self.note_gateway_list(gateways);
        let key = DeriveKey {
            generation: self.gateway_generation,
            mode,
            hop,
            pref,
            query: query_lower,
        };
        let _ = derived.update(key, gateways, mode == VpnMode::Mixnet);
    }
}

/// True when a newer authoritative `BridgeEvent::Config` arrived since the
/// request started. Only `app::apply_config` bumps the revision.
fn config_superseded(app: &NymLiteApp, revision: u64) -> bool {
    app.config.is_none() || app.config_revision() != revision
}

fn apply_command_to_bridge(command: ApplyCommand) -> Command {
    match command {
        ApplyCommand::SetEntryPoint(point) => Command::SetEntryPoint(point),
        ApplyCommand::SetExitPoint(point) => Command::SetExitPoint(point),
        ApplyCommand::SetExitClass(class) => Command::SetExitClass(class),
    }
}

// ── app-level hooks (called from app.rs) ────────────────────────────────────

/// Sends the ordered daemon commands for a staged selection one at a time.
/// Optimistically updates the local config like legacy `selectNode`; the
/// second command is only sent after the first succeeds, and failures restore
/// the previous config unless a newer authoritative config event arrived.
pub fn apply_location(
    app: &mut NymLiteApp,
    hop: Hop,
    node: LocationNode,
    region_mark: Option<ClientRegionMark>,
) {
    if app.locations_ui.pending_apply.is_some() {
        return;
    }
    if app.locations_ui.pending_class.is_some() {
        app.push_notice(
            NoticeKind::Warn,
            "Wait for the exit class change to finish.",
        );
        return;
    }
    let Some(config) = app.config.as_ref() else {
        return;
    };
    let pref = app.exit_class_pref;
    let commands = match nodes::apply_commands(hop, &node, pref) {
        Ok(commands) => commands,
        Err(err) => {
            app.push_notice(NoticeKind::Danger, err);
            return;
        }
    };
    let prev_entry = config.entry_point.clone();
    let prev_exit = config.exit_point.clone();
    let prev_residential = config.residential_exit;
    let prev_datacenter = config.datacenter_exit;

    // Optimistic config update (legacy `selectNode`).
    if let Some(config) = app.config.as_mut() {
        match hop {
            Hop::Entry => {
                if let Ok(point) = node.to_entry() {
                    config.entry_point = point;
                }
            }
            Hop::Exit => {
                if let Ok(point) = node.to_exit() {
                    config.exit_point = point;
                }
                if node.is_gateway() || node.is_random() {
                    config.residential_exit = false;
                    config.datacenter_exit = false;
                }
            }
        }
    }
    let config_revision = app.config_revision();

    let mut commands = commands.into_iter();
    let Some(first) = commands.next() else {
        return;
    };
    let first_id = app
        .bridge
        .as_ref()
        .and_then(|bridge| bridge.send(apply_command_to_bridge(first.clone())));
    let Some(first_id) = first_id else {
        if let Some(config) = app.config.as_mut() {
            config.entry_point = prev_entry;
            config.exit_point = prev_exit;
            config.residential_exit = prev_residential;
            config.datacenter_exit = prev_datacenter;
        }
        let text = crate::app::friendly_error("Set location", "Bridge unavailable");
        app.push_notice(NoticeKind::Danger, text);
        app.mark_bridge_down("The VPN service bridge is not running.");
        return;
    };

    app.locations_ui.applying = true;
    app.locations_ui.pending_apply = Some(PendingApply {
        hop,
        node,
        region_mark,
        current_id: first_id,
        in_flight: first,
        remaining: commands.collect(),
        node_committed: false,
        class_committed: false,
        prev_entry,
        prev_exit,
        prev_residential,
        prev_datacenter,
        config_revision,
        error: None,
        // "Apply & reconnect" always connects after a successful apply:
        // reconnect the live tunnel, or connect fresh when disconnected.
        reconnect: true,
    });
}

/// Applies the exit-class filter with the legacy browse-only rules: pinned or
/// random exits keep the preference client-side without touching daemon flags.
/// Shared by the Locations class control and Settings' default exit class.
pub fn set_exit_class(app: &mut NymLiteApp, cls: ExitClass) {
    // Serialize class changes with an in-flight location apply (Settings and
    // Locations share this path).
    if app.locations_ui.pending_apply.is_some() {
        app.push_notice(NoticeKind::Warn, "Wait for the location change to finish.");
        return;
    }
    // Only one SetExitClass may be in flight; overlapping changes are ignored
    // so a second request cannot overwrite the single pending slot and orphan
    // the first optimistic update.
    if app.locations_ui.pending_class.is_some() {
        return;
    }
    let previous_pref = app.exit_class_pref;
    app.exit_class_pref = cls;
    app.persist_exit_class_pref();
    let Some(config) = app.config.as_ref() else {
        return;
    };
    let exit = config.exit_point.clone();
    if !nodes::exit_uses_class_filter(&exit) || matches!(exit, ExitPoint::Random) {
        return;
    }
    let prev_residential = config.residential_exit;
    let prev_datacenter = config.datacenter_exit;
    let (residential, datacenter) = match cls {
        ExitClass::Any => (false, false),
        ExitClass::Residential => (true, false),
        ExitClass::Datacenter => (false, true),
    };
    if let Some(config) = app.config.as_mut() {
        config.residential_exit = residential;
        config.datacenter_exit = datacenter;
    }
    let config_revision = app.config_revision();
    let id = app
        .bridge
        .as_ref()
        .and_then(|bridge| bridge.send(Command::SetExitClass(cls)));
    match id {
        Some(id) => {
            app.locations_ui.pending_class = Some(PendingExitClass {
                id,
                prev_pref: previous_pref,
                desired: cls,
                prev_residential,
                prev_datacenter,
                config_revision,
            });
        }
        None => {
            if let Some(config) = app.config.as_mut() {
                config.residential_exit = prev_residential;
                config.datacenter_exit = prev_datacenter;
            }
            app.exit_class_pref = previous_pref;
            app.persist_exit_class_pref();
            let text = crate::app::friendly_error("Set exit class", "Bridge unavailable");
            app.push_notice(NoticeKind::Danger, text);
            app.mark_bridge_down("The VPN service bridge is not running.");
        }
    }
}

fn restore_pending_apply_config(app: &mut NymLiteApp, pending: &PendingApply) {
    if config_superseded(app, pending.config_revision) {
        return;
    }
    // Roll back only the uncommitted portions: a command that already
    // succeeded stays applied until the daemon's authoritative config arrives.
    let changed_class =
        pending.hop == Hop::Exit && (pending.node.is_gateway() || pending.node.is_random());
    if let Some(config) = app.config.as_mut() {
        if !pending.node_committed {
            match pending.hop {
                Hop::Entry => config.entry_point = pending.prev_entry.clone(),
                Hop::Exit => config.exit_point = pending.prev_exit.clone(),
            }
        }
        if changed_class && !pending.class_committed {
            config.residential_exit = pending.prev_residential;
            config.datacenter_exit = pending.prev_datacenter;
        }
    }
}

fn finish_pending_apply(app: &mut NymLiteApp, pending: PendingApply) {
    app.locations_ui.applying = false;
    if let Some(error) = pending.error.as_ref() {
        crate::shell::logger::warn(&format!(
            "locations apply failed: hop={:?} node={:?} error={error}",
            pending.hop, pending.node
        ));
        restore_pending_apply_config(app, &pending);
        // The pin command may have succeeded even though the follow-up class
        // command failed; keep the client region origin so the region shows
        // Active once the authoritative config reflects the pin.
        if pending.node_committed
            && let Some(mark) = &pending.region_mark
        {
            app.locations_ui
                .client_regions
                .insert(pending.hop, mark.clone());
            if app.locations_ui.prefs_loaded {
                app.locations_ui.save_prefs();
            }
        }
        app.push_notice(NoticeKind::Danger, error.clone());
        // Draft is preserved so the user can retry or cancel.
        return;
    }
    match &pending.region_mark {
        Some(mark) => {
            app.locations_ui
                .client_regions
                .insert(pending.hop, mark.clone());
        }
        None => {
            app.locations_ui.client_regions.remove(&pending.hop);
        }
    }
    if app.locations_ui.prefs_loaded {
        app.locations_ui.save_prefs();
    }
    crate::shell::logger::info(&format!(
        "locations apply ok: hop={:?} node={:?} reconnect={}",
        pending.hop, pending.node, pending.reconnect
    ));
    if pending.hop == Hop::Exit {
        let gw_type = app.mode().gateway_type(Hop::Exit);
        let view = nodes::resolve_location(&pending.node, app.gateways_for(gw_type));
        if let Some(code) = view.country_code.clone() {
            app.record_exit(&code);
        }
    }
    if app
        .locations_ui
        .draft
        .as_ref()
        .is_some_and(|draft| draft.hop == pending.hop)
    {
        app.locations_ui.draft = None;
    }
    // "Apply & reconnect": the daemon only stores the new node on
    // SetEntry/ExitPoint, so cycle the live tunnel to apply it now — or
    // start a fresh connection when disconnected, as the label promises.
    if pending.reconnect {
        if app.tunnel_active() {
            app.request_reconnect();
        } else {
            app.connect();
        }
    }
}

/// Handles command results for pending location applies and class changes.
/// Returns `true` when the result belonged to one of them.
pub fn handle_command_result(
    app: &mut NymLiteApp,
    id: RequestId,
    command: &'static str,
    result: &Result<CommandOutput, String>,
) -> bool {
    let mut handled = false;

    if matches!(result, Ok(CommandOutput::Gateways { .. })) {
        // app.rs inserts the new list right after this hook returns; bump the
        // generation now so the next frame re-derives country groups.
        app.locations_ui.invalidate_gateways();
    }

    if app
        .locations_ui
        .pending_class
        .as_ref()
        .is_some_and(|pending| pending.id == id)
    {
        let pending = app
            .locations_ui
            .pending_class
            .take()
            .expect("pending class checked above");
        if let Err(err) = result {
            if !config_superseded(app, pending.config_revision) {
                if let Some(config) = app.config.as_mut() {
                    config.residential_exit = pending.prev_residential;
                    config.datacenter_exit = pending.prev_datacenter;
                }
                app.exit_class_pref = pending.prev_pref;
                app.persist_exit_class_pref();
            }
            let text = crate::app::friendly_error(command, err);
            app.push_notice(NoticeKind::Danger, text);
        }
        handled = true;
    }

    let is_apply = app
        .locations_ui
        .pending_apply
        .as_ref()
        .is_some_and(|pending| pending.current_id == id);
    if is_apply {
        let mut follow_up: Option<ApplyCommand> = None;
        let mut complete = false;
        let mut finished: Option<PendingApply> = None;
        let mut bridge_down = false;
        {
            let pending = app
                .locations_ui
                .pending_apply
                .as_mut()
                .expect("pending apply checked above");
            match result {
                Ok(_) => {
                    match pending.in_flight {
                        ApplyCommand::SetEntryPoint(_) | ApplyCommand::SetExitPoint(_) => {
                            pending.node_committed = true;
                        }
                        ApplyCommand::SetExitClass(_) => {
                            pending.class_committed = true;
                        }
                    }
                    if let Some(next) = pending.remaining.pop_front() {
                        follow_up = Some(next);
                    } else {
                        complete = true;
                    }
                }
                Err(err) => {
                    pending.remaining.clear();
                    pending.error = Some(crate::app::friendly_error(command, err));
                    complete = true;
                }
            }
        }
        if complete {
            finished = app.locations_ui.pending_apply.take();
        }

        if let Some(next) = follow_up {
            let next_id = app
                .bridge
                .as_ref()
                .and_then(|bridge| bridge.send(apply_command_to_bridge(next.clone())));
            match next_id {
                Some(next_id) => {
                    if let Some(pending) = app.locations_ui.pending_apply.as_mut() {
                        pending.current_id = next_id;
                        pending.in_flight = next;
                    }
                }
                None => {
                    let mut pending = app
                        .locations_ui
                        .pending_apply
                        .take()
                        .expect("pending apply exists when follow-up send fails");
                    pending.remaining.clear();
                    pending.error = Some(crate::app::friendly_error(
                        "Set location",
                        "Bridge unavailable",
                    ));
                    bridge_down = true;
                    finished = Some(pending);
                }
            }
        }

        if let Some(pending) = finished {
            finish_pending_apply(app, pending);
        }
        if bridge_down {
            app.mark_bridge_down("The VPN service bridge is not running.");
        }
        handled = true;
    }

    handled
}

/// Clears in-flight location state when the daemon bridge session resets,
/// restoring the pre-apply config while keeping the staged draft.
pub fn reset_pending(app: &mut NymLiteApp) {
    app.locations_ui.applying = false;
    if let Some(pending) = app.locations_ui.pending_apply.take() {
        restore_pending_apply_config(app, &pending);
    }
    if let Some(pending) = app.locations_ui.pending_class.take() {
        if !config_superseded(app, pending.config_revision) {
            if let Some(config) = app.config.as_mut() {
                config.residential_exit = pending.prev_residential;
                config.datacenter_exit = pending.prev_datacenter;
            }
            app.exit_class_pref = pending.prev_pref;
            app.persist_exit_class_pref();
        } else {
            // A newer authoritative config event arrived while the class RPC
            // was in flight: keep its flags, but only keep the optimistic pref
            // when that incoming filtered config actually reflects it.
            let reflects_pending = app.config.as_ref().is_some_and(|config| {
                nodes::exit_uses_class_filter(&config.exit_point)
                    && nodes::exit_class_from_config(config) == pending.desired
            });
            if !reflects_pending {
                app.exit_class_pref = pending.prev_pref;
                app.persist_exit_class_pref();
            }
        }
    }
}

// ── screen-local state helpers ──────────────────────────────────────────────

enum Action {
    Apply {
        hop: Hop,
        node: LocationNode,
        region_mark: Option<ClientRegionMark>,
    },
    Warn(String),
    SetExitClass(ExitClass),
    Retry(GatewayType),
    ChangeHop(Hop),
}

struct CountryGroup {
    code: String,
    name: String,
    /// Indices into the current gateway slice, sorted by performance score.
    all: Vec<usize>,
    /// Indices matching the current class filter/search (same order as `all`).
    filtered: Vec<usize>,
    point: Option<Pos2>,
    /// Class counts over `filtered`, computed once when the groups are derived.
    counts: ClassCounts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeriveKey {
    generation: u64,
    mode: VpnMode,
    hop: Hop,
    pref: ExitClass,
    query: String,
}

#[derive(Default)]
struct DerivedGroups {
    key: Option<DeriveKey>,
    groups: Vec<CountryGroup>,
    available_codes: HashSet<String>,
    totals: ClassCounts,
    computations: u64,
}

impl DerivedGroups {
    fn update(
        &mut self,
        key: DeriveKey,
        gateways: &[Gateway],
        mixnet: bool,
    ) -> (&[CountryGroup], &HashSet<String>, ClassCounts) {
        if self.key.as_ref() != Some(&key) {
            let derived = derive_groups(gateways, mixnet, key.pref, &key.query);
            self.groups = derived.groups;
            self.available_codes = derived.available_codes;
            self.totals = derived.totals;
            self.computations += 1;
            self.key = Some(key);
        }
        (&self.groups, &self.available_codes, self.totals)
    }

    fn current(&self) -> (&[CountryGroup], &HashSet<String>, ClassCounts) {
        (&self.groups, &self.available_codes, self.totals)
    }

    #[cfg(test)]
    fn computations(&self) -> u64 {
        self.computations
    }
}

struct DerivedGroupsResult {
    groups: Vec<CountryGroup>,
    available_codes: HashSet<String>,
    totals: ClassCounts,
}

/// Country to auto-open in the rail for a search query: a country-name/
/// code match wins over any gateway/city match (first group); none when
/// the query is empty or nothing matches.
fn best_search_code<'a>(groups: &'a [CountryGroup], query_lower: &str) -> Option<&'a str> {
    if query_lower.is_empty() {
        return None;
    }
    groups
        .iter()
        .find(|g| nodes::country_matches_lower(&g.name, &g.code, query_lower))
        .or_else(|| groups.first())
        .map(|g| g.code.as_str())
}

/// Derives sorted country groups, filtered indices and counts. Gateways are
/// borrowed from the daemon list (only indices are stored) and the query is
/// already normalized lowercase.
fn derive_groups(
    gateways: &[Gateway],
    mixnet: bool,
    pref: ExitClass,
    query_lower: &str,
) -> DerivedGroupsResult {
    let mut by_country: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, gw) in gateways.iter().enumerate() {
        if let Some(code) = nodes::gateway_country_code(gw) {
            by_country
                .entry(code.to_ascii_uppercase())
                .or_default()
                .push(index);
        }
    }
    let mut groups = Vec::with_capacity(by_country.len());
    for (code, mut all) in by_country {
        all.sort_by(|&a, &b| {
            let ra = nodes::score_rank(nodes::gateway_score(&gateways[a], mixnet));
            let rb = nodes::score_rank(nodes::gateway_score(&gateways[b], mixnet));
            rb.cmp(&ra)
        });
        let name = nodes::country_name(&code);
        let country_ok = nodes::country_matches_lower(&name, &code, query_lower);
        let filtered: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&index| {
                let gw = &gateways[index];
                nodes::matches_filter(nodes::gateway_class(gw), pref)
                    && (country_ok || nodes::gw_matches_lower(gw, query_lower))
            })
            .collect();
        if filtered.is_empty() {
            continue;
        }
        let mut lat = 0.0f64;
        let mut lon = 0.0f64;
        let mut located = 0u32;
        for &index in &all {
            if let Some((la, lo)) = nodes::gateway_lat_lon(&gateways[index]) {
                lat += la;
                lon += lo;
                located += 1;
            }
        }
        let point = (located > 0)
            .then(|| map::project((lat / located as f64) as f32, (lon / located as f64) as f32));
        // Class mix describes the country as a whole, not the filtered
        // view: counts over `all` so a Residential filter does not hide
        // the datacenter share.
        let mut counts = ClassCounts::default();
        for &index in &all {
            match nodes::gateway_class(&gateways[index]) {
                NodeClass::Residential => counts.residential += 1,
                NodeClass::Datacenter => counts.datacenter += 1,
                NodeClass::Unknown => counts.unknown += 1,
            }
        }
        groups.push(CountryGroup {
            code,
            name,
            all,
            filtered,
            point,
            counts,
        });
    }
    groups.sort_by(|a, b| a.name.cmp(&b.name));
    let available_codes: HashSet<String> = groups.iter().map(|g| g.code.clone()).collect();
    let totals = nodes::class_counts(gateways);
    DerivedGroupsResult {
        groups,
        available_codes,
        totals,
    }
}

enum RegionEvent {
    SelectRegion {
        country_code: String,
        name: String,
        native: bool,
    },
    SelectGateway(String),
    ToggleFavorite(String),
}

struct ApplyBarOwned {
    title: String,
    detail: String,
}

struct ScreenCtx<'a> {
    world: &'a World,
    mesh: &'a mut egui::Mesh,
    flags: Option<&'a FlagAtlas>,
    hop: Hop,
    is_exit: bool,
    mixnet: bool,
    gateways: &'a [Gateway],
    groups: &'a [CountryGroup],
    available_codes: &'a HashSet<String>,
    active_key: Option<&'a str>,
    active_region_key: Option<&'a str>,
    shown_key: Option<&'a str>,
    selected_code: Option<&'a str>,
    current_code: Option<&'a str>,
    selected_auto: bool,
    selected_random: bool,
    pref: ExitClass,
    filter_active: bool,
    loading_block: bool,
    show_empty: bool,
    list_present: bool,
    current_node: Option<&'a LocationNode>,
    active_draft: Option<&'a DraftState>,
    apply_data: Option<&'a ApplyBarOwned>,
    reconnect: bool,
    now: f64,
}

fn try_stage_node(
    ui: &mut LocationsUi,
    hop: Hop,
    current: Option<&LocationNode>,
    active_key: Option<&str>,
    active_region_key: Option<&str>,
    node: LocationNode,
) {
    if ui.applying {
        return;
    }
    let (Some(current), Some(active_key)) = (current, active_key) else {
        return;
    };
    // Clicking the already-staged node a second time deselects it (clears
    // the draft, reverting to the applied selection).
    if let Some(draft) = ui.draft.as_ref()
        && draft.hop == hop
        && draft.region.is_none()
        && draft.node == node
    {
        crate::shell::logger::info(&format!(
            "locations deselect: hop={hop:?} node={node:?} (second click clears draft)"
        ));
        ui.draft = None;
        return;
    }
    ui.draft = nodes::stage_node(hop, current, active_key, active_region_key, node);
}

fn toggle_favorite(ui: &mut LocationsUi, hop: Hop, gateway_id: &str) {
    let key = favorite_key(hop, gateway_id);
    if ui.favorite_gateways.contains(&key) {
        ui.favorite_gateways.remove(&key);
    } else {
        ui.favorite_gateways.insert(key);
    }
}

fn try_stage_region(
    ui: &mut LocationsUi,
    hop: Hop,
    current: Option<&LocationNode>,
    active_key: Option<&str>,
    active_region_key: Option<&str>,
    country_code: &str,
    name: &str,
    native: bool,
) {
    if ui.applying {
        return;
    }
    let (Some(current), Some(active_key)) = (current, active_key) else {
        return;
    };
    // Second click on the staged region deselects it.
    if let Some(draft) = ui.draft.as_ref()
        && draft.hop == hop
        && let Some(region) = draft.region.as_ref()
        && region.country_code == country_code
        && region.name == name
    {
        ui.draft = None;
        return;
    }
    ui.draft = nodes::stage_region(
        hop,
        current,
        active_key,
        active_region_key,
        country_code,
        name,
        native,
    );
}

fn apply_action_for(
    draft: &DraftState,
    groups: &[CountryGroup],
    gateways: &[Gateway],
    hop: Hop,
) -> Action {
    match &draft.region {
        Some(region) => {
            let candidates: Vec<&Gateway> = groups
                .iter()
                .find(|group| group.code.eq_ignore_ascii_case(&region.country_code))
                .map(|group| {
                    group
                        .filtered
                        .iter()
                        .map(|&index| &gateways[index])
                        .collect()
                })
                .unwrap_or_default();
            match nodes::resolve_region_apply_refs(
                region,
                &candidates,
                crate::app::random_fraction(),
            ) {
                Ok((node, region_mark)) => Action::Apply {
                    hop,
                    node,
                    region_mark,
                },
                Err(name) => Action::Warn(format!(
                    "No matching gateways in {name} for the current filters."
                )),
            }
        }
        None => Action::Apply {
            hop,
            node: draft.node.clone(),
            region_mark: None,
        },
    }
}

// ── main screen ─────────────────────────────────────────────────────────────

/// Keeps `applying` tied to `pending_apply` when the hop changes, so an
/// in-flight apply can never leave the Apply bar looking live but inert.
fn note_hop(ui_state: &mut LocationsUi, hop: Hop) {
    if ui_state.last_hop != Some(hop) {
        ui_state.draft = None;
        ui_state.applying = ui_state.pending_apply.is_some();
        ui_state.last_hop = Some(hop);
        ui_state.active_code = None;
        // Collapsed regions intentionally survive hop switches (per-hop keys).
    }
}

/// Hop changes are blocked while a location apply is in flight; the click
/// surfaces a notice instead of silently dropping the pending state.
fn change_hop(app: &mut NymLiteApp, next: Hop) -> bool {
    if app.locations_ui.pending_apply.is_some() {
        app.push_notice(NoticeKind::Warn, "Wait for the location change to finish.");
        return false;
    }
    app.locations_hop = next;
    app.locations_ui.draft = None;
    app.locations_ui.applying = false;
    app.locations_ui.last_hop = Some(next);
    true
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, now: f64) {
    let mut ui_state = std::mem::take(&mut app.locations_ui);
    if !ui_state.prefs_loaded {
        ui_state.prefs_loaded = true;
        ui_state.load_prefs();
    }
    let prefs_snapshot = (
        ui_state.collapsed_regions.clone(),
        ui_state.favorite_gateways.clone(),
        ui_state.view_mode,
        ui_state.client_regions.clone(),
    );
    let flags = app.flags.take();
    let hop = app.locations_hop;

    note_hop(&mut ui_state, hop);

    let is_exit = hop == Hop::Exit;
    let (mode, current_node) = match app.config.as_ref() {
        Some(config) => (
            VpnMode::from_config(config),
            Some(if is_exit {
                LocationNode::from_exit(&config.exit_point)
            } else {
                LocationNode::from_entry(&config.entry_point)
            }),
        ),
        None => (VpnMode::Wg, None),
    };
    let mixnet = mode == VpnMode::Mixnet;
    let gw_type = mode.gateway_type(hop);
    let list_present = app.gateways.contains_key(&gw_type);
    let gateways: &[Gateway] = app.gateways.get(&gw_type).map(Vec::as_slice).unwrap_or(&[]);
    ui_state.note_gateway_list(gateways);
    let loading = app.gateways_loading.contains(&gw_type);
    let error = app.gateways_error.get(&gw_type).cloned();
    // The class preference governs exit selection only; it must not
    // filter (or appear to filter) the Entry list.
    let pref = if is_exit {
        app.exit_class_pref
    } else {
        ExitClass::Any
    };
    let filter_active = !pref.is_any();
    let tunnel_active = matches!(
        app.tunnel,
        Some(TunnelState::Connected { .. } | TunnelState::Connecting { .. })
    );

    // Search + class filter groups (legacy `groups` useMemo), cached by
    // gateway-list generation, mode, hop, class preference and query.
    let query_lower = nodes::normalize_query(&ui_state.query);
    let mut derived = std::mem::take(&mut ui_state.derived);
    ui_state.prepare_derived(&mut derived, gateways, mode, hop, pref, query_lower.clone());
    let (groups, available_codes, totals) = derived.current();
    if let Some(code) = ui_state.active_code.as_deref()
        && !available_codes.contains(code)
    {
        ui_state.active_code = None;
    }
    // Searching should surface the matching country in the rail directly,
    // without requiring a map click first. Runs once per distinct query
    // (so closing the rail sticks until the query changes again); a
    // country-name/code match wins over a gateway/city match.
    if query_lower.is_empty() {
        ui_state.search_opened_for.clear();
    } else if ui_state.search_opened_for != query_lower {
        ui_state.search_opened_for = query_lower.clone();
        let best = best_search_code(&groups, &query_lower).map(str::to_owned);
        if let Some(code) = best {
            ui_state.active_code = Some(code);
        }
    }
    if ui_state.last_active_code != ui_state.active_code {
        // Collapsed regions intentionally survive country selection changes.
        ui_state.last_active_code = ui_state.active_code.clone();
    }

    let active_key = current_node.as_ref().map(LocationNode::key);
    let marked_region = ui_state.client_regions.get(&hop).cloned();
    let active_region_mark = match (&marked_region, &current_node) {
        (Some(mark), Some(LocationNode::Gateway { id })) if mark.gateway_id == *id => {
            Some(mark.clone())
        }
        _ => None,
    };
    let active_region_key =
        nodes::active_region_key(current_node.as_ref(), active_region_mark.as_ref());
    let active_draft = ui_state
        .draft
        .as_ref()
        .filter(|draft| draft.is_live(hop, active_key.as_deref(), active_region_key.as_deref()))
        .cloned();
    let shown_draft = if ui_state.applying {
        ui_state
            .draft
            .as_ref()
            .filter(|draft| draft.hop == hop)
            .cloned()
    } else {
        active_draft.clone()
    };
    let draft_region = shown_draft.as_ref().and_then(|draft| draft.region.clone());
    let shown_node = shown_draft
        .as_ref()
        .map(|draft| draft.node.clone())
        .or_else(|| current_node.clone());
    let shown_view = shown_node
        .as_ref()
        .map(|node| nodes::resolve_location(node, gateways));
    let active_view = current_node
        .as_ref()
        .map(|node| nodes::resolve_location(node, gateways));
    let active_key_str = active_key.as_deref();
    let active_region_key_str = active_region_key.as_deref();
    let shown_key = match &shown_draft {
        Some(draft) => Some(draft.selection_key()),
        None => active_key.clone(),
    };
    let selected_code = draft_region
        .as_ref()
        .map(|region| region.country_code.clone())
        .or_else(|| {
            shown_view
                .as_ref()
                .and_then(|view| view.country_code.clone())
        });
    let current_code = active_view
        .as_ref()
        .and_then(|view| view.country_code.clone());
    let selected_auto = matches!(shown_node, Some(LocationNode::Auto { .. }));
    let selected_random = matches!(shown_node, Some(LocationNode::Random));
    let loading_block = loading && !list_present;
    let show_empty = !loading_block && list_present && groups.is_empty();

    let apply_data = match (&shown_draft, &shown_node, &shown_view) {
        (Some(_), Some(node), Some(view)) => {
            let (title, detail) = nodes::summarize_selection(node, view, draft_region.as_ref());
            Some(ApplyBarOwned { title, detail })
        }
        _ => None,
    };

    let hop_index = if is_exit { 1 } else { 0 };
    let view_index = match ui_state.view_mode {
        ViewMode::Map => 0,
        ViewMode::List => 1,
    };
    let mut actions: Vec<Action> = Vec::new();
    let mut clear_filters_clicked = false;
    // Class and hop controls are disabled while an apply is in flight.
    let pending_apply = ui_state.pending_apply.is_some();

    {
        let world = &app.world;
        let mesh = &mut app.mesh;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(Margin {
                left: 24,
                right: 24,
                top: 16,
                bottom: 18,
            }))
            .show(ctx, |ui| {
                let full_rect = ui.max_rect();
                let painter = ui.painter().clone();
                painter.rect_filled(full_rect, CornerRadius::ZERO, theme::BG);

                // Single toolbar row (no page title — the top bar already
                // labels this tab): filter group on the left (search + class),
                // view group on the right (hop + view segmented, count chips).
                // The hop determines the subtitle meaning previously shown
                // here (Entry = traffic enters, Exit = traffic leaves).
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let options = ["Any", "Residential", "Datacenter"];
                    // Adaptive toolbar: shrink the search field (and drop the
                    // count chips when very narrow) so the merged single row
                    // never overflows at smaller effective widths / DPI.
                    let avail_w = ui.available_width();
                    // Class selection is exit-only (see `pref` above).
                    let class_w = if is_exit {
                        segmented::segmented_size(ui.painter(), &options).x
                    } else {
                        0.0
                    };
                    let right_est = segmented::segmented_size(ui.painter(), &["Entry", "Exit"]).x
                        + segmented::segmented_size(ui.painter(), &["Map", "List"]).x
                        + 170.0
                        + 4.0 * 10.0;
                    let search_w =
                        (avail_w - class_w - 20.0 - right_est - 20.0).clamp(170.0, 300.0);
                    let show_chips = avail_w >= 950.0;
                    crate::widgets::inputs::search_input(
                        ui,
                        &mut ui_state.query,
                        "Search country, city, gateway or ASN",
                        search_w,
                    );
                    if is_exit {
                        let selected = match pref {
                            ExitClass::Any => 0,
                            ExitClass::Residential => 1,
                            ExitClass::Datacenter => 2,
                        };
                        let size = segmented::segmented_size(ui.painter(), &options);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        let class_click = segmented::segmented_at(
                            ui,
                            "loc-class",
                            rect,
                            &options,
                            selected,
                            true,
                        );
                        if !pending_apply && let Some(index) = class_click {
                            let cls = match index {
                                0 => ExitClass::Any,
                                1 => ExitClass::Residential,
                                _ => ExitClass::Datacenter,
                            };
                            actions.push(Action::SetExitClass(cls));
                        }
                        popovers::help_tip(ui, "loc-class-help", HELP_TEXT);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if let Some(index) = segmented_click(
                            ui,
                            "loc-hop",
                            &[("Entry", None), ("Exit", None)],
                            hop_index,
                        ) {
                            let next = if index == 0 { Hop::Entry } else { Hop::Exit };
                            actions.push(Action::ChangeHop(next));
                        }
                        if let Some(index) = segmented_click(
                            ui,
                            "loc-view",
                            &[("Map", Some(Icon::Map)), ("List", Some(Icon::List))],
                            view_index,
                        ) {
                            let next = if index == 0 {
                                ViewMode::Map
                            } else {
                                ViewMode::List
                            };
                            if next != ui_state.view_mode {
                                ui_state.view_mode = next;
                                ui_state.active_code = None;
                                if next == ViewMode::Map {
                                    ui_state.map_view = MapView::full();
                                }
                            }
                        }
                        if show_chips {
                            let dc = badges::count_chip(
                                ui,
                                &totals.datacenter.to_string(),
                                BadgeTone::Datacenter,
                                Some(Icon::Server),
                            );
                            let _ = tooltips::attach_tooltip(dc, "Datacenter gateways");
                            let res = badges::count_chip(
                                ui,
                                &totals.residential.to_string(),
                                BadgeTone::Residential,
                                Some(Icon::Home),
                            );
                            let _ = tooltips::attach_tooltip(res, "Residential gateways");
                        }
                    });
                });
                ui.add_space(10.0);

                // Error banner (only when no gateway list is loaded).
                if let Some(err) = error.as_ref()
                    && !list_present
                {
                    let mut retry = false;
                    egui::Frame::NONE
                        .fill(theme::DANGER_SOFT)
                        .stroke(Stroke::new(1.0_f32, theme::DANGER_BORDER))
                        .corner_radius(CornerRadius::same(theme::RADIUS))
                        .inner_margin(Margin::symmetric(14, 11))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    icon_rect.center(),
                                    16.0,
                                    Icon::Alert,
                                    theme::DANGER,
                                    1.8,
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(err)
                                            .size(theme::FONT_BODY)
                                            .color(theme::DANGER_TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if buttons::small_button(ui, "Retry", ButtonStyle::Secondary)
                                        .clicked()
                                    {
                                        retry = true;
                                    }
                                });
                            });
                        });
                    if retry {
                        actions.push(Action::Retry(gw_type));
                    }
                    ui.add_space(10.0);
                }

                let mut screen_ctx = ScreenCtx {
                    world,
                    mesh,
                    flags: flags.as_ref(),
                    hop,
                    is_exit,
                    mixnet,
                    gateways,
                    groups,
                    available_codes: &available_codes,
                    active_key: active_key_str,
                    active_region_key: active_region_key_str,
                    shown_key: shown_key.as_deref(),
                    selected_code: selected_code.as_deref(),
                    current_code: current_code.as_deref(),
                    selected_auto,
                    selected_random,
                    pref,
                    filter_active,
                    loading_block,
                    show_empty,
                    list_present,
                    current_node: current_node.as_ref(),
                    active_draft: active_draft.as_ref(),
                    apply_data: apply_data.as_ref(),
                    reconnect: tunnel_active,
                    now,
                };

                match ui_state.view_mode {
                    ViewMode::Map => show_map_view(
                        ui,
                        &mut ui_state,
                        &mut screen_ctx,
                        &mut actions,
                        &mut clear_filters_clicked,
                    ),
                    ViewMode::List => show_list_view(
                        ui,
                        &mut ui_state,
                        &mut screen_ctx,
                        &mut actions,
                        &mut clear_filters_clicked,
                    ),
                }

                if loading_block {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            });
    }

    app.flags = flags;
    ui_state.derived = derived;
    if ui_state.collapsed_regions != prefs_snapshot.0
        || ui_state.favorite_gateways != prefs_snapshot.1
        || ui_state.view_mode != prefs_snapshot.2
        || ui_state.client_regions != prefs_snapshot.3
    {
        ui_state.save_prefs();
    }
    app.locations_ui = ui_state;

    if clear_filters_clicked {
        app.locations_ui.query.clear();
        actions.push(Action::SetExitClass(ExitClass::Any));
    }

    for action in actions {
        match action {
            Action::Apply {
                hop,
                node,
                region_mark,
            } => apply_location(app, hop, node, region_mark),
            Action::Warn(text) => app.push_notice(NoticeKind::Warn, text),
            Action::SetExitClass(cls) => {
                if app.locations_ui.pending_apply.is_none() {
                    set_exit_class(app, cls);
                }
            }
            Action::Retry(_) => {
                let mode = app.mode();
                app.ensure_gateways_for_mode(mode);
            }
            Action::ChangeHop(next) => {
                let _ = change_hop(app, next);
            }
        }
    }
}

// ── map view ────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn show_map_view(
    ui: &mut Ui,
    ui_state: &mut LocationsUi,
    ctx: &mut ScreenCtx<'_>,
    actions: &mut Vec<Action>,
    clear_filters: &mut bool,
) {
    let avail = ui.available_rect_before_wrap();
    let height = avail.height().max(320.0);
    let gap = 14.0;
    let rail_w = if avail.width() >= 900.0 {
        380.0
    } else {
        (avail.width() * 0.38).clamp(240.0, 380.0)
    };
    let stage_w = (avail.width() - rail_w - gap).max(0.0);
    let stage_rect = Rect::from_min_size(avail.min, vec2(stage_w, height));
    let rail_rect = Rect::from_min_size(
        pos2(stage_rect.right() + gap, avail.min.y),
        vec2(rail_w, height),
    );

    let overlay_open = ctx.loading_block || ctx.show_empty;
    let mut view = ui_state.map_view.clamp();

    // Precompute UI rects for interaction exclusion.
    let tools_y = stage_rect.top() + 16.0;
    let auto_text_w = widgets::text_width(ui.painter(), "Automatic", theme::font(12.5));
    let random_text_w = widgets::text_width(ui.painter(), "Random", theme::font(12.5));
    let pill_w = |text_w: f32| 13.0 * 2.0 + 14.0 + 7.0 + text_w;
    let auto_rect = Rect::from_min_size(
        pos2(stage_rect.left() + 16.0, tools_y),
        vec2(pill_w(auto_text_w), 34.0),
    );
    let random_rect = Rect::from_min_size(
        pos2(auto_rect.right() + 8.0, tools_y),
        vec2(pill_w(random_text_w), 34.0),
    );

    // Legacy `@media (max-width: 720px)` hides the Fit label (icon only) and
    // the legend hint. Viewport width = avail + 24px page padding per side.
    let compact_chrome = avail.width() + 48.0 <= 720.0;
    let fit_text_w = widgets::text_width(ui.painter(), "Fit", theme::font(12.0));
    let fit_w = if compact_chrome {
        9.0 * 2.0 + 15.0
    } else {
        9.0 * 2.0 + 15.0 + 5.0 + fit_text_w
    };
    let zoom_inner_w = 30.0 + 42.0 + 30.0 + 7.0 + fit_w + 4.0 * 2.0;
    let zoom_w = zoom_inner_w + 4.0 * 2.0;
    let zoom_h = 30.0 + 4.0 * 2.0;
    let zoom_rect = Rect::from_min_size(
        pos2(
            stage_rect.right() - 16.0 - zoom_w,
            stage_rect.bottom() - 16.0 - zoom_h,
        ),
        vec2(zoom_w, zoom_h),
    );
    let zoom_plus = Rect::from_min_size(
        pos2(zoom_rect.left() + 4.0, zoom_rect.top() + 4.0),
        vec2(30.0, 30.0),
    );
    let zoom_level = Rect::from_min_size(
        pos2(zoom_plus.right() + 2.0, zoom_rect.top() + 4.0),
        vec2(42.0, 30.0),
    );
    let zoom_minus = Rect::from_min_size(
        pos2(zoom_level.right() + 2.0, zoom_rect.top() + 4.0),
        vec2(30.0, 30.0),
    );
    let zoom_sep_x = zoom_minus.right() + 2.0 + 3.5;
    let zoom_fit = Rect::from_min_size(
        pos2(zoom_minus.right() + 2.0 + 7.0 + 2.0, zoom_rect.top() + 4.0),
        vec2(fit_w, 30.0),
    );

    let map_response = if overlay_open {
        None
    } else {
        Some(ui.interact(stage_rect, Id::new("loc-stage"), Sense::click_and_drag()))
    };
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let over_tools = pointer
        .is_some_and(|p| auto_rect.contains(p) || random_rect.contains(p) || zoom_rect.contains(p));

    // Dot hit-test positions for the current view (used to avoid map clicks
    // underneath dots and to prioritise dot interaction).
    let mut dot_hits: Vec<(String, Pos2)> = Vec::new();
    {
        let fit = view.fit(stage_rect);
        for group in ctx.groups {
            let Some(point) = group.point else {
                continue;
            };
            for off in view.wrap_offsets() {
                let pos = fit.to_screen(pos2(point.x + off, point.y), view, stage_rect);
                if stage_rect.expand(12.0).contains(pos) {
                    dot_hits.push((group.code.clone(), pos));
                }
            }
        }
    }
    let over_dot = pointer.is_some_and(|p| {
        dot_hits
            .iter()
            .any(|(_, pos)| (p.x - pos.x).abs() <= 14.0 && (p.y - pos.y).abs() <= 14.0)
    });

    // Hover highlight for available countries.
    let mut hovered_code: Option<String> = None;
    if let (Some(resp), Some(pos)) = (map_response.as_ref(), pointer)
        && resp.hovered()
        && stage_rect.contains(pos)
        && !overlay_open
        && !over_tools
        && !over_dot
        && !resp.dragged()
    {
        let fit = view.fit(stage_rect);
        let map_pos = fit.to_map(pos, view, stage_rect);
        if let Some(index) = ctx.world.country_at(map_pos) {
            let code = ctx.world.countries[index].code.to_owned();
            if ctx.available_codes.contains(&code) {
                hovered_code = Some(code);
            }
        }
    }
    if hovered_code.is_some() || over_dot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    // Wheel zoom, drag pan, double-click zoom.
    if let Some(resp) = map_response.as_ref()
        && !overlay_open
    {
        let fit = view.fit(stage_rect);
        if resp.hovered()
            && let Some(pos) = pointer
            && !over_tools
        {
            // Legacy wheel math (`Locations.tsx` onWheel): CSS-pixel deltaY
            // (sign flipped: wheel-up is negative there, positive in egui),
            // factor = exp(-deltaY * unit * 0.0018) clamped to [0.5, 2].
            // egui reports wheel lines at 40pt/line in raw_scroll_delta,
            // which would zoom far slower than the browser's ~120 physical
            // px per notch, so convert per event unit instead: one notch is
            // 120 physical px = 120 / pixels_per_point CSS px; point deltas
            // arrive already in logical (CSS-like) points; page deltas use
            // the stage height, mirroring deltaMode 2.
            let ppp = ui.ctx().pixels_per_point();
            let css_delta: f32 = ui.input(|i| {
                let mut total = 0.0f32;
                for event in &i.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = event {
                        total += match unit {
                            egui::MouseWheelUnit::Line => delta.y * 120.0 / ppp,
                            egui::MouseWheelUnit::Point => delta.y,
                            egui::MouseWheelUnit::Page => delta.y * stage_rect.height(),
                        };
                    }
                }
                total
            });
            if css_delta.abs() > 0.01 {
                let (fx, fy) = fit.fraction(pos, stage_rect);
                let factor = (css_delta * 0.0018).exp().clamp(0.5, 2.0);
                view = view.zoom_at(factor, fx, fy);
                ui_state.map_view = view;
            }
        }
        if resp.dragged_by(PointerButton::Primary) && !over_tools && !over_dot {
            let delta = ui.input(|i| i.pointer.delta());
            if fit.content.x > 0.0 && fit.content.y > 0.0 {
                let dx = delta.x / fit.content.x * view.width;
                let dy = delta.y / fit.content.y * view.height;
                view = view.pan_by(-dx, -dy);
                ui_state.map_view = view;
            }
        }
        if resp.double_clicked()
            && let Some(pos) = pointer
            && !over_tools
            && !over_dot
        {
            let fit = view.fit(stage_rect);
            let (fx, fy) = fit.fraction(pos, stage_rect);
            view = view.zoom_at(1.8, fx, fy);
            ui_state.map_view = view;
        }
    }

    // Escape closes the rail panel (legacy listens on window keydown).
    if ui_state.active_code.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui_state.active_code = None;
    }

    // Keyboard shortcuts (skipped while a text field has focus).
    if ui.ctx().memory(|m| m.focused().is_none()) {
        let (plus, minus, home, left, right, up, down) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals),
                i.key_pressed(egui::Key::Minus),
                i.key_pressed(egui::Key::Num0),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
            )
        });
        if plus {
            view = view.zoom_at(1.4, 0.5, 0.5);
            ui_state.map_view = view;
        }
        if minus {
            view = view.zoom_at(1.0 / 1.4, 0.5, 0.5);
            ui_state.map_view = view;
        }
        if home {
            view = MapView::full();
            ui_state.map_view = view;
        }
        if left {
            view = view.pan_by(-view.width * 0.12, 0.0);
            ui_state.map_view = view;
        }
        if right {
            view = view.pan_by(view.width * 0.12, 0.0);
            ui_state.map_view = view;
        }
        if up {
            view = view.pan_by(0.0, -view.height * 0.12);
            ui_state.map_view = view;
        }
        if down {
            view = view.pan_by(0.0, view.height * 0.12);
            ui_state.map_view = view;
        }
    }

    // Country click on the map background.
    if let (Some(resp), Some(pos)) = (map_response.as_ref(), pointer)
        && resp.clicked()
        && !overlay_open
        && !over_tools
        && !over_dot
        && stage_rect.contains(pos)
    {
        let fit = view.fit(stage_rect);
        let map_pos = fit.to_map(pos, view, stage_rect);
        if let Some(index) = ctx.world.country_at(map_pos) {
            let code = ctx.world.countries[index].code.to_owned();
            if ctx.available_codes.contains(&code) {
                // Second click on the open country closes the rail (and
                // deselects via try_stage_node below).
                if ui_state.active_code.as_deref() == Some(code.as_str()) {
                    ui_state.active_code = None;
                } else {
                    ui_state.active_code = Some(code.clone());
                }
                try_stage_node(
                    ui_state,
                    ctx.hop,
                    ctx.current_node,
                    ctx.active_key,
                    ctx.active_region_key,
                    LocationNode::Country { code },
                );
            }
        }
    }

    // Paint the map stage.
    let painter = ui.painter().clone();
    // `.loc-stage` box-shadow: 0 18px 44px rgba(0,0,0,.28).
    painter.add(
        Shadow {
            offset: [0, 18],
            blur: 44,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 71),
        }
        .as_shape(stage_rect, CornerRadius::same(22)),
    );
    let stage_clip = painter.with_clip_rect(stage_rect);
    // Filled stage panel (SURFACE against the BG page) so the map frame
    // reads as a distinct panel, not just a hairline on the background.
    stage_clip.rect_filled(stage_rect, CornerRadius::same(22), theme::SURFACE);
    paint_locations_world(
        ctx.world,
        ctx.mesh,
        &stage_clip,
        stage_rect,
        view,
        hovered_code.as_deref(),
        ctx.selected_code,
        ctx.available_codes,
    );
    stage_clip.line_segment(
        [
            pos2(stage_rect.left() + 22.0, stage_rect.top() + 1.0),
            pos2(stage_rect.right() - 22.0, stage_rect.top() + 1.0),
        ],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 10)),
    );
    stage_clip.rect_stroke(
        stage_rect,
        CornerRadius::same(22),
        Stroke::new(1.5_f32, theme::LINE_STRONG),
        StrokeKind::Inside,
    );

    // Dots (sorted so active/current/selected draw last).
    let fit = view.fit(stage_rect);
    let mut dots: Vec<(&CountryGroup, Pos2, f32)> = Vec::new();
    for group in ctx.groups {
        let Some(point) = group.point else {
            continue;
        };
        for off in view.wrap_offsets() {
            let pos = fit.to_screen(pos2(point.x + off, point.y), view, stage_rect);
            if !stage_rect.expand(12.0).contains(pos) {
                continue;
            }
            let selected = ctx.selected_code == Some(group.code.as_str());
            let current = ctx.current_code == Some(group.code.as_str());
            let active = ui_state.active_code.as_deref() == Some(group.code.as_str());
            let priority = if active {
                3
            } else if selected || current {
                2
            } else {
                0
            };
            dots.push((group, pos, priority as f32));
        }
    }
    dots.sort_by(|a, b| a.2.total_cmp(&b.2));
    for (group, pos, _) in dots {
        let counts = group.counts;
        let class = nodes::dot_class(counts);
        let size = nodes::dot_size(group.filtered.len());
        let selected = ctx.selected_code == Some(group.code.as_str());
        let current = ctx.current_code == Some(group.code.as_str());
        let hit = Rect::from_center_size(pos, vec2(28.0, 28.0));
        let response = if overlay_open {
            None
        } else {
            Some(ui.interact(hit, Id::new(("loc-dot", &group.code)), Sense::click()))
        };
        let hovered = response.as_ref().is_some_and(|r| r.hovered());
        let scale = if selected || current {
            1.2
        } else if hovered {
            1.35
        } else {
            1.0
        };
        let r = size * 0.5 * scale;
        let (color, rgb) = match class {
            DotClass::Res | DotClass::Mix => (theme::ACCENT, (20u8, 231u8, 111u8)),
            DotClass::Dc => (theme::INFO, (106, 169, 255)),
            DotClass::Unk => (theme::TEXT_DIM, (255, 255, 255)),
        };
        if class == DotClass::Mix {
            stage_clip.circle_filled(
                pos,
                r + 5.0,
                Color32::from_rgba_unmultiplied(106, 169, 255, 46),
            );
        }
        if class != DotClass::Unk {
            stage_clip.circle_filled(
                pos,
                r + 4.0,
                Color32::from_rgba_unmultiplied(rgb.0, rgb.1, rgb.2, 40),
            );
            stage_clip.circle_filled(
                pos,
                r + 8.0,
                Color32::from_rgba_unmultiplied(rgb.0, rgb.1, rgb.2, 18),
            );
        } else {
            stage_clip.circle_filled(
                pos,
                r + 3.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            );
        }
        if selected {
            stage_clip.circle_filled(pos, r + 4.0, theme::BG);
            stage_clip.circle_filled(pos, r + 2.0, theme::TEXT_2);
        } else if current {
            stage_clip.circle_filled(pos, r + 4.0, theme::BG);
            stage_clip.circle_filled(pos, r + 2.0, theme::ACCENT_STRONG);
        }
        stage_clip.circle_filled(pos, r, color);
        if current {
            stage_clip.circle_stroke(
                pos,
                r + 12.0,
                Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(20, 231, 111, 180)),
            );
        }
        if let Some(response) = response {
            let count = group.filtered.len();
            let tip = format!(
                "{}: {count} {}",
                group.name,
                if count == 1 { "gateway" } else { "gateways" }
            );
            let response = tooltips::attach_tooltip(response, tip);
            if response.clicked() {
                // Second click on the open country's dot closes the rail
                // (and deselects via try_stage_node below).
                if ui_state.active_code.as_deref() == Some(group.code.as_str()) {
                    ui_state.active_code = None;
                } else {
                    ui_state.active_code = Some(group.code.clone());
                }
                try_stage_node(
                    ui_state,
                    ctx.hop,
                    ctx.current_node,
                    ctx.active_key,
                    ctx.active_region_key,
                    LocationNode::Country {
                        code: group.code.clone(),
                    },
                );
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
    }

    // Map tools: Automatic / Random pills.
    if paint_map_pill(
        ui,
        auto_rect,
        "loc-auto-pill",
        "Automatic",
        "Let the service pick the fastest gateway",
        Icon::Bolt,
        ctx.selected_auto,
        !overlay_open,
    ) && !overlay_open
    {
        ui_state.active_code = None;
        // Clicking again while an Automatic draft is staged cancels it,
        // reverting to the applied selection.
        if matches!(
            ui_state.draft.as_ref().map(|d| &d.node),
            Some(LocationNode::Auto { .. })
        ) && !ui_state.applying
        {
            ui_state.draft = None;
        } else {
            let node = ctx
                .current_node
                .map(nodes::pick_auto_node)
                .unwrap_or_else(LocationNode::default_auto);
            try_stage_node(
                ui_state,
                ctx.hop,
                ctx.current_node,
                ctx.active_key,
                ctx.active_region_key,
                node,
            );
        }
    }
    if paint_map_pill(
        ui,
        random_rect,
        "loc-random-pill",
        "Random",
        "Pick a random gateway for every connection",
        Icon::Layers,
        ctx.selected_random,
        !overlay_open,
    ) && !overlay_open
    {
        ui_state.active_code = None;
        // Clicking again while a Random draft is staged cancels it.
        if matches!(
            ui_state.draft.as_ref().map(|d| &d.node),
            Some(LocationNode::Random)
        ) && !ui_state.applying
        {
            ui_state.draft = None;
        } else {
            try_stage_node(
                ui_state,
                ctx.hop,
                ctx.current_node,
                ctx.active_key,
                ctx.active_region_key,
                LocationNode::Random,
            );
        }
    }

    // Legend (pointer-events: none).
    paint_map_legend(&painter, stage_rect);

    // Zoom controls. The panel background must paint before the buttons:
    // painting it afterwards would dim their icons under its translucent fill.
    paint_zoom_panel_bg(&painter, zoom_rect);
    let at_min_zoom = view.width <= map::MIN_ZOOM_WIDTH + 0.5;
    let is_world = view.width >= map::MAP_WIDTH - 0.5;
    if paint_zoom_button(
        ui,
        zoom_plus,
        Icon::Plus,
        None,
        !at_min_zoom && !overlay_open,
        "Zoom in (+)",
    ) {
        view = view.zoom_at(1.45, 0.5, 0.5);
        ui_state.map_view = view;
    }
    if paint_zoom_button(
        ui,
        zoom_minus,
        Icon::Minus,
        None,
        !is_world && !overlay_open,
        "Zoom out (−)",
    ) {
        view = view.zoom_at(1.0 / 1.45, 0.5, 0.5);
        ui_state.map_view = view;
    }
    if paint_zoom_button(
        ui,
        zoom_fit,
        Icon::Fit,
        if compact_chrome { None } else { Some("Fit") },
        !is_world && !overlay_open,
        "Show the full world (0)",
    ) {
        view = MapView::full();
        ui_state.map_view = view;
    }
    paint_zoom_panel_fg(&painter, zoom_rect, zoom_level, zoom_sep_x, view);

    // Loading / empty overlay.
    if overlay_open {
        let overlay = painter.with_clip_rect(stage_rect);
        overlay.rect_filled(
            stage_rect,
            CornerRadius::same(22),
            Color32::from_rgba_unmultiplied(11, 14, 18, 140),
        );
        if show_state_card(
            ui,
            stage_rect.center(),
            ctx.loading_block,
            ctx.filter_active,
            ctx.pref,
            ctx.now,
        ) {
            *clear_filters = true;
        }
    }
    // Rail: country panel or empty hint + Apply bar.
    paint_rail(ui, ui_state, ctx, rail_rect, actions);
}

/// Paints one ring as individual segments, skipping artificial dateline
/// edges: segments lying on the lon ±180 cut (x=0 / x=MAP_WIDTH in map
/// space, both endpoints) and any segment jumping >400 map units in x
/// (ring-closing dateline jump). Without this, wrapped views show a
/// spurious straight seam line where the two world copies meet.
fn paint_ring_segments(
    painter: &egui::Painter,
    ring: &[Pos2],
    fit: &map::MapFit,
    view: MapView,
    rect: Rect,
    off: f32,
    stroke: Stroke,
) {
    let screen = |p: Pos2| fit.to_screen(pos2(p.x + off, p.y), view, rect);
    for (a, b) in map::ring_visible_segments(ring) {
        painter.add(egui::Shape::line_segment([screen(a), screen(b)], stroke));
    }
}

fn paint_locations_world(
    world: &World,
    mesh: &mut egui::Mesh,
    painter: &egui::Painter,
    rect: Rect,
    view: MapView,
    hovered_code: Option<&str>,
    selected_code: Option<&str>,
    available_codes: &HashSet<String>,
) {
    let fit = view.fit(rect);
    let offsets = view.wrap_offsets();
    let shifted = |p: Pos2, off: f32| pos2(p.x + off, p.y);
    // Grid lines (shared graticule helpers, evenly spaced in screen space).
    let grid = Stroke::new(0.7_f32, theme::GRID);
    for lat in map::graticule_lats() {
        let y = map::lat_to_y(lat);
        for off in &offsets {
            painter.add(egui::Shape::line_segment(
                [
                    fit.to_screen(shifted(pos2(0.0, y), *off), view, rect),
                    fit.to_screen(shifted(pos2(map::MAP_WIDTH, y), *off), view, rect),
                ],
                grid,
            ));
        }
    }
    for lon in map::graticule_lons() {
        let x = map::lon_to_x(lon as f32);
        for off in &offsets {
            painter.add(egui::Shape::line_segment(
                [
                    fit.to_screen(shifted(pos2(x, 0.0), *off), view, rect),
                    fit.to_screen(shifted(pos2(x, map::map_height()), *off), view, rect),
                ],
                grid,
            ));
        }
    }

    for off in &offsets {
        let mut index = 0usize;
        for country in &world.countries {
            let color = if selected_code == Some(country.code) {
                theme::LAND_SELECTED
            } else if hovered_code == Some(country.code) {
                theme::LAND_HOVER
            } else if available_codes.contains(country.code) {
                theme::LAND_AVAILABLE
            } else {
                theme::LAND
            };
            for ring in &country.rings {
                for point in ring {
                    let vertex = &mut mesh.vertices[index];
                    vertex.pos = fit.to_screen(shifted(*point, *off), view, rect);
                    vertex.color = color;
                    index += 1;
                }
            }
        }
        if index == mesh.vertices.len() {
            painter.add(egui::Shape::mesh(mesh.clone()));
        }
    }

    let base = Stroke::new(0.9_f32, theme::COUNTRY_STROKE);
    for off in &offsets {
        for country in &world.countries {
            for ring in &country.rings {
                paint_ring_segments(painter, ring, &fit, view, rect, *off, base);
            }
        }
    }
    for (code, stroke) in [
        (
            hovered_code,
            Stroke::new(1.0_f32, theme::COUNTRY_STROKE_HOVER),
        ),
        (
            selected_code,
            Stroke::new(1.2_f32, theme::COUNTRY_STROKE_SELECTED),
        ),
    ] {
        let Some(code) = code else { continue };
        if let Some(index) = world.index_of(code) {
            for off in &offsets {
                for ring in &world.countries[index].rings {
                    paint_ring_segments(painter, ring, &fit, view, rect, *off, stroke);
                }
            }
        }
    }
}

fn paint_map_pill(
    ui: &Ui,
    rect: Rect,
    id_salt: &'static str,
    label: &str,
    tip: &str,
    icon: Icon,
    active: bool,
    interactive: bool,
) -> bool {
    let response = if interactive {
        Some(tooltips::attach_tooltip(
            ui.interact(rect, Id::new(id_salt), Sense::click()),
            tip,
        ))
    } else {
        None
    };
    let hovered = response.as_ref().is_some_and(|r| r.hovered());
    let painter = ui.painter();
    let fill = if active {
        Color32::from_rgba_unmultiplied(20, 231, 111, 31)
    } else if hovered {
        theme::SURFACE_2
    } else {
        Color32::from_rgba_unmultiplied(11, 14, 18, 209)
    };
    let border = if active {
        Color32::from_rgba_unmultiplied(20, 231, 111, 140)
    } else {
        theme::LINE_STRONG
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let fg = if active {
        theme::ACCENT_STRONG
    } else if hovered {
        theme::TEXT
    } else {
        theme::TEXT_2
    };
    paint_icon(
        painter,
        pos2(rect.left() + 13.0 + 7.0, rect.center().y),
        14.0,
        icon,
        fg,
        1.8 * 14.0 / 24.0,
    );
    painter.text(
        pos2(rect.left() + 13.0 + 14.0 + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(12.5),
        fg,
    );
    let clicked = response.as_ref().is_some_and(|r| r.clicked());
    if clicked {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    clicked
}

fn paint_map_legend(painter: &egui::Painter, stage_rect: Rect) {
    let font = theme::font(11.5);
    let res_w = widgets::text_width(painter, "Residential", font.clone());
    let dc_w = widgets::text_width(painter, "Datacenter", font.clone());
    let width = 12.0 * 2.0 + 8.0 + 5.0 + res_w + 13.0 + 8.0 + 5.0 + dc_w;
    let rect = Rect::from_min_size(
        pos2(stage_rect.left() + 16.0, stage_rect.bottom() - 16.0 - 24.0),
        vec2(width, 24.0),
    );
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        Color32::from_rgba_unmultiplied(11, 14, 18, 184),
        Stroke::new(1.0_f32, theme::LINE),
        StrokeKind::Inside,
    );
    let cy = rect.center().y;
    let mut x = rect.left() + 12.0;
    painter.circle_filled(pos2(x + 4.0, cy), 4.0, theme::ACCENT);
    x += 8.0 + 5.0;
    painter.text(
        pos2(x, cy),
        Align2::LEFT_CENTER,
        "Residential",
        font.clone(),
        theme::TEXT_DIM,
    );
    x += res_w + 13.0;
    painter.circle_filled(pos2(x + 4.0, cy), 4.0, theme::INFO);
    x += 8.0 + 5.0;
    painter.text(
        pos2(x, cy),
        Align2::LEFT_CENTER,
        "Datacenter",
        font.clone(),
        theme::TEXT_DIM,
    );
    let _ = dc_w;
}

/// Zoom HUD container background. Painted before the buttons so their
/// icons sit on top of the translucent panel fill (legacy `.map-zoom` is
/// the flex container behind its buttons).
fn paint_zoom_panel_bg(painter: &egui::Painter, rect: Rect) {
    // `.map-zoom { box-shadow: 0 8px 24px rgba(0,0,0,.35) }`.
    painter.add(
        Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 89),
        }
        .as_shape(rect, CornerRadius::same(12)),
    );
    painter.rect(
        rect,
        CornerRadius::same(12),
        Color32::from_rgba_unmultiplied(11, 14, 18, 214),
        Stroke::new(1.0_f32, theme::LINE_STRONG),
        StrokeKind::Inside,
    );
}

/// Zoom HUD level readout and separator, painted after the buttons.
fn paint_zoom_panel_fg(
    painter: &egui::Painter,
    rect: Rect,
    level_rect: Rect,
    sep_x: f32,
    view: MapView,
) {
    painter.text(
        level_rect.center(),
        Align2::CENTER_CENTER,
        format!("{}%", (view.zoom_factor() * 100.0).round() as i32),
        theme::font_semibold(11.5),
        theme::TEXT_2,
    );
    painter.line_segment(
        [
            pos2(sep_x, rect.center().y - 9.0),
            pos2(sep_x, rect.center().y + 9.0),
        ],
        Stroke::new(1.0_f32, theme::LINE_STRONG),
    );
}

fn paint_zoom_button(
    ui: &Ui,
    rect: Rect,
    icon: Icon,
    label: Option<&str>,
    enabled: bool,
    tip: &str,
) -> bool {
    let response = if enabled {
        Some(tooltips::attach_tooltip(
            ui.interact(
                rect,
                Id::new(("loc-zoom-btn", rect.min.x as i32)),
                Sense::click(),
            ),
            tip,
        ))
    } else {
        None
    };
    let hovered = enabled && response.as_ref().is_some_and(|r| r.hovered());
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(
            rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        );
    }
    let base = if hovered { theme::TEXT } else { theme::TEXT_2 };
    let fg = if enabled {
        base
    } else {
        crate::widgets::disabled(base, 0.32)
    };
    match label {
        Some(text) => {
            let font = theme::font(12.0);
            let text_w = widgets::text_width(painter, text, font.clone());
            let group_w = 15.0 + 5.0 + text_w;
            let start = rect.center().x - group_w * 0.5;
            paint_icon(
                painter,
                pos2(start + 7.5, rect.center().y),
                15.0,
                icon,
                fg,
                1.8 * 15.0 / 24.0,
            );
            painter.text(
                pos2(start + 15.0 + 5.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                fg,
            );
        }
        None => {
            paint_icon(painter, rect.center(), 15.0, icon, fg, 1.8 * 15.0 / 24.0);
        }
    }
    let clicked = response.as_ref().is_some_and(|r| r.clicked());
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    clicked
}

fn show_state_card(
    ui: &mut Ui,
    center: Pos2,
    loading: bool,
    filter_active: bool,
    pref: ExitClass,
    now: f64,
) -> bool {
    let width = 480.0_f32.min(ui.max_rect().width() - 48.0).max(260.0);
    let height = if loading { 120.0 } else { 196.0 };
    let card = Rect::from_center_size(center, vec2(width, height));
    let painter = ui.painter().clone();
    // `.map-empty-card { box-shadow: var(--shadow-pop) }`.
    painter.add(
        Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 115),
        }
        .as_shape(card, CornerRadius::same(theme::RADIUS_LG)),
    );
    painter.rect(
        card,
        CornerRadius::same(theme::RADIUS_LG),
        theme::SURFACE,
        Stroke::new(1.0_f32, theme::LINE_STRONG),
        StrokeKind::Inside,
    );
    let mut clear = false;
    if loading {
        badges::paint_spinner(
            &painter,
            pos2(card.center().x, card.top() + 42.0),
            18.0,
            theme::TEXT,
            now,
        );
        painter.text(
            pos2(card.center().x, card.top() + 76.0),
            Align2::CENTER_CENTER,
            "Fetching gateways…",
            theme::font(theme::FONT_BODY),
            theme::TEXT_DIM,
        );
    } else {
        paint_icon(
            &painter,
            pos2(card.center().x, card.top() + 42.0),
            28.0,
            Icon::Globe,
            theme::TEXT_DIM.gamma_multiply(0.55),
            1.8,
        );
        let strong = if filter_active {
            format!(
                "No {} gateways match your filters",
                pref.label().to_ascii_lowercase()
            )
        } else {
            "No gateways match your search".to_owned()
        };
        painter.text(
            pos2(card.center().x, card.top() + 74.0),
            Align2::CENTER_CENTER,
            strong,
            theme::font(14.0),
            theme::TEXT_2,
        );
        let body = if filter_active && pref == ExitClass::Residential {
            "Residential gateways are few and may not be available in every region or mode."
        } else {
            "Try a different country, city or gateway name."
        };
        let galley = painter.layout(
            body.to_owned(),
            theme::font(theme::FONT_BODY),
            theme::TEXT_DIM,
            width - 64.0,
        );
        let body_w = galley.size().x;
        let body_h = galley.size().y;
        painter.galley(
            pos2(card.center().x - body_w * 0.5, card.top() + 94.0),
            galley,
            theme::TEXT_DIM,
        );
        let _ = body_h;
        let btn_rect = Rect::from_center_size(
            pos2(card.center().x, card.bottom() - 32.0),
            vec2(170.0, 30.0),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(btn_rect)
                .layout(Layout::top_down(Align::Center)),
            |ui| {
                if buttons::small_button(ui, "Show all gateways", ButtonStyle::Secondary).clicked()
                {
                    clear = true;
                }
            },
        );
    }
    clear
}

// ── rail & apply bar ────────────────────────────────────────────────────────

fn paint_rail(
    ui: &mut Ui,
    ui_state: &mut LocationsUi,
    ctx: &mut ScreenCtx<'_>,
    rail_rect: Rect,
    actions: &mut Vec<Action>,
) {
    let painter = ui.painter().clone();
    let rail_clip = painter.with_clip_rect(rail_rect);
    rail_clip.rect(
        rail_rect,
        CornerRadius::same(22),
        theme::SURFACE,
        Stroke::new(1.5_f32, theme::LINE_STRONG),
        StrokeKind::Inside,
    );
    let inner = rail_rect.shrink(1.0);
    let show_apply = ctx.apply_data.is_some();
    let apply_h = if show_apply { 116.0 } else { 0.0 };
    let content_rect = Rect::from_min_max(
        inner.min,
        pos2(inner.right(), (inner.bottom() - apply_h).max(inner.top())),
    );

    let active_group = ui_state
        .active_code
        .as_deref()
        .and_then(|code| ctx.groups.iter().find(|group| group.code == code));
    if let Some(group) = active_group {
        // Panel header. The country box is inset symmetrically (8px on
        // every side) with radius 14 = outer panel radius 22 - 8, so its
        // corners are concentric with the panel's; the close button sits
        // inside the box's right end instead of beside it (which made the
        // right inset 42px against 4px everywhere else).
        const HEADER_BOX_INSET: f32 = 8.0;
        const HEADER_BOX_RADIUS: u8 = 14;
        let header = Rect::from_min_size(content_rect.min, vec2(content_rect.width(), 64.0));
        rail_clip.line_segment(
            [header.left_bottom(), header.right_bottom()],
            Stroke::new(1.0_f32, theme::LINE),
        );
        let box_rect = header.shrink(HEADER_BOX_INSET);
        let close_rect = Rect::from_center_size(
            pos2(
                box_rect.right() - HEADER_BOX_INSET - 15.0,
                box_rect.center().y,
            ),
            vec2(30.0, 30.0),
        );
        let pick_rect = Rect::from_min_max(
            box_rect.min,
            pos2(close_rect.left() - 4.0, box_rect.bottom()),
        );
        let country_key = nodes::country_key(&group.code);
        let whole_active = ctx.active_key == Some(country_key.as_str());
        let whole_staged = ctx.shown_key == Some(country_key.as_str()) && !whole_active;
        let pick_resp = ui.interact(
            pick_rect,
            Id::new(("loc-panel-pick", &group.code)),
            Sense::click(),
        );
        let pick_hovered = pick_resp.hovered();
        if whole_active {
            rail_clip.rect_filled(
                box_rect,
                CornerRadius::same(HEADER_BOX_RADIUS),
                mix_color(theme::SURFACE, theme::ACCENT, 0.06),
            );
        } else if whole_staged {
            rail_clip.rect_filled(
                box_rect,
                CornerRadius::same(HEADER_BOX_RADIUS),
                mix_color(theme::SURFACE, theme::VIOLET, 0.10),
            );
            // No accent bar here: at the box edge it collides with the
            // rounded corner and reads as detached/misaligned. The tint,
            // border, and Staged badge carry the state.
        } else if pick_hovered {
            rail_clip.rect_filled(
                box_rect,
                CornerRadius::same(HEADER_BOX_RADIUS),
                mix_color(theme::SURFACE, Color32::WHITE, 0.045),
            );
        }
        rail_clip.rect_stroke(
            box_rect,
            CornerRadius::same(HEADER_BOX_RADIUS),
            Stroke::new(1.2_f32, theme::COUNTRY_STROKE),
            StrokeKind::Inside,
        );
        let flag_rect = Rect::from_min_size(
            pos2(box_rect.left() + 10.0, box_rect.center().y - 11.5),
            vec2(32.0, 23.0),
        );
        paint_flag(&rail_clip, flag_rect, &group.code, ctx.flags);
        let title_left = flag_rect.right() + 11.0;
        let title_right = close_rect.left() - 12.0;
        let title_y = box_rect.top() + 16.0;
        let sub_y = box_rect.top() + 35.0;
        let pick_w = pick_state_width(&rail_clip, whole_active, whole_staged);
        let name_max =
            (title_right - title_left - if pick_w > 0.0 { pick_w + 6.0 } else { 0.0 }).max(0.0);
        let name_font = theme::font(16.0);
        let name = widgets::truncate_text(&rail_clip, &group.name, name_font.clone(), name_max);
        let name_drawn = rail_clip.text(
            pos2(title_left, title_y),
            Align2::LEFT_CENTER,
            &name,
            name_font,
            theme::TEXT,
        );
        if pick_w > 0.0 {
            paint_pick_state_at(
                &rail_clip,
                pos2(name_drawn.right() + 6.0, title_y - 9.0),
                whole_active,
                whole_staged,
            );
        }
        let counts = group.counts;
        let plural = if group.filtered.len() == 1 {
            "gateway"
        } else {
            "gateways"
        };
        let mut sub = format!(
            "{}{} {}",
            group.filtered.len(),
            if group.filtered.len() != group.all.len() {
                format!(" of {}", group.all.len())
            } else {
                String::new()
            },
            plural
        );
        if counts.residential > 0 {
            sub.push_str(&format!(" · {} residential", counts.residential));
        }
        if counts.datacenter > 0 {
            sub.push_str(&format!(" · {} datacenter", counts.datacenter));
        }
        if counts.unknown > 0 {
            sub.push_str(&format!(" · {} unknown", counts.unknown));
        }
        let sub = widgets::truncate_text(
            &rail_clip,
            &sub,
            theme::font(12.0),
            (title_right - title_left).max(0.0),
        );
        rail_clip.text(
            pos2(title_left, sub_y),
            Align2::LEFT_CENTER,
            sub,
            theme::font(12.0),
            theme::TEXT_DIM,
        );
        let title_tip = if ctx.is_exit {
            format!("Select {} as a whole country for the exit", group.name)
        } else {
            format!("Select {} as a whole country for the entry", group.name)
        };
        let pick_resp = tooltips::attach_tooltip(pick_resp, title_tip);
        if pick_resp.clicked() {
            try_stage_node(
                ui_state,
                ctx.hop,
                ctx.current_node,
                ctx.active_key,
                ctx.active_region_key,
                LocationNode::Country {
                    code: group.code.clone(),
                },
            );
        }
        if pick_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        // Close button (X drawn manually; the icon set has no X glyph).
        let close_resp = ui.interact(
            close_rect,
            Id::new(("loc-panel-close", &group.code)),
            Sense::click(),
        );
        let close_hovered = close_resp.hovered();
        rail_clip.rect(
            close_rect,
            CornerRadius::same(8),
            if close_hovered {
                theme::SURFACE_2
            } else {
                theme::SURFACE
            },
            Stroke::new(1.0_f32, theme::LINE),
            StrokeKind::Inside,
        );
        let cx = close_rect.center();
        let xc = if close_hovered {
            theme::TEXT
        } else {
            theme::TEXT_2
        };
        let s = 4.5;
        rail_clip.line_segment(
            [pos2(cx.x - s, cx.y - s), pos2(cx.x + s, cx.y + s)],
            Stroke::new(1.8_f32, xc),
        );
        rail_clip.line_segment(
            [pos2(cx.x + s, cx.y - s), pos2(cx.x - s, cx.y + s)],
            Stroke::new(1.8_f32, xc),
        );
        let staged_here = ui_state
            .draft
            .as_ref()
            .is_some_and(|draft| draft.hop == ctx.hop);
        let close_resp = tooltips::attach_tooltip(
            close_resp,
            if staged_here {
                "Clear staged change and close"
            } else {
                "Close (Esc)"
            },
        );
        if close_resp.clicked() && !ui_state.applying {
            ui_state.active_code = None;
            if staged_here {
                ui_state.draft = None;
            }
        }
        if close_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        // Scrollable region/gateway body. The bottom stops short of the
        // panel's rounded corner: a square-clipped row sliding under the
        // arc read as broken (visible after cancelling a staged change,
        // when the scroll area extends to the panel bottom).
        let body_rect = Rect::from_min_max(
            pos2(content_rect.left(), header.bottom()),
            pos2(content_rect.max.x, content_rect.max.y - 12.0),
        );
        if body_rect.height() > 1.0 {
            let flags = ctx.flags;
            let active_key = ctx.active_key;
            let active_region_key = ctx.active_region_key;
            let shown_key = ctx.shown_key;
            let hop = ctx.hop;
            let is_exit = ctx.is_exit;
            let mixnet = ctx.mixnet;
            let gateways = ctx.gateways;
            let current_node = ctx.current_node;
            let body_w = body_rect.width();
            let all_refs: Vec<&Gateway> = group.all.iter().map(|&index| &gateways[index]).collect();
            let filtered_refs: Vec<&Gateway> = group
                .filtered
                .iter()
                .map(|&index| &gateways[index])
                .collect();
            let mut staged_event: Option<RegionEvent> = None;
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_width(body_w);
                    ui.set_height(body_rect.height());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ScrollArea::vertical()
                        .id_salt(("loc-rail-scroll", &group.code))
                        .max_height(body_rect.height())
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Available width inside the scroll viewport
                            // (excludes the scrollbar): forcing the full
                            // panel width pushed rows past the right border.
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if let Some(event) = show_country_regions(
                                ui,
                                &group.code,
                                &group.name,
                                is_exit,
                                mixnet,
                                &all_refs,
                                &filtered_refs,
                                active_key,
                                active_region_key,
                                shown_key,
                                &mut ui_state.collapsed_regions,
                                &mut ui_state.favorite_gateways,
                                flags,
                                false,
                                hop,
                            ) {
                                staged_event = Some(event);
                            }
                            // Trailing padding so the last row sits inside
                            // the panel border instead of flush against it.
                            ui.add_space(10.0);
                        });
                },
            );
            if let Some(event) = staged_event {
                match event {
                    RegionEvent::SelectRegion {
                        country_code,
                        name,
                        native,
                    } => try_stage_region(
                        ui_state,
                        hop,
                        current_node,
                        active_key,
                        active_region_key,
                        &country_code,
                        &name,
                        native,
                    ),
                    RegionEvent::SelectGateway(id) => try_stage_node(
                        ui_state,
                        hop,
                        current_node,
                        active_key,
                        active_region_key,
                        LocationNode::Gateway { id },
                    ),
                    RegionEvent::ToggleFavorite(id) => toggle_favorite(ui_state, hop, &id),
                }
            }
        }
    } else if paint_rail_favorites(ui, ui_state, ctx, content_rect) {
        // Favorites list rendered (and handled) inside paint_rail_favorites.
    } else {
        paint_rail_empty(&rail_clip, content_rect);
    }

    // Rail Apply bar.
    if let Some(data) = ctx.apply_data {
        let apply_rect =
            Rect::from_min_max(pos2(inner.left(), inner.bottom() - apply_h), inner.max);
        let (apply_clicked, cancel_clicked) = show_apply_bar(
            ui,
            apply_rect,
            ctx.hop,
            data,
            ctx.reconnect,
            ui_state.applying,
            true,
        );
        if cancel_clicked && !ui_state.applying {
            ui_state.draft = None;
        }
        if apply_clicked
            && !ui_state.applying
            && let Some(draft) = ctx.active_draft
        {
            actions.push(apply_action_for(draft, ctx.groups, ctx.gateways, ctx.hop));
        }
    }

    // Repaint the panel border last: egui clips are rectangular, so rows
    // painted by the scroll areas can cross the rounded corners; the border
    // stroke on top keeps every row visibly inside the box.
    painter.rect(
        rail_rect,
        CornerRadius::same(22),
        Color32::TRANSPARENT,
        Stroke::new(1.5_f32, theme::LINE_STRONG),
        StrokeKind::Inside,
    );
}

/// Favorites section shown in the rail when no country is active and the
/// current hop has pinned gateways. Returns true when rendered.
fn paint_rail_favorites(
    ui: &mut Ui,
    ui_state: &mut LocationsUi,
    ctx: &ScreenCtx<'_>,
    rect: Rect,
) -> bool {
    let favorites: Vec<&Gateway> = ctx
        .gateways
        .iter()
        .filter(|gw| {
            ui_state
                .favorite_gateways
                .contains(&favorite_key(ctx.hop, &gw.identity_key))
        })
        .collect();
    if favorites.is_empty() {
        return false;
    }
    let painter = ui.painter().clone();
    let clip = painter.with_clip_rect(rect);
    let header_h = 44.0;
    let header = Rect::from_min_size(rect.min, vec2(rect.width(), header_h));
    clip.text(
        header.center(),
        Align2::CENTER_CENTER,
        format!("Favorites · {} pinned {}", favorites.len(), ctx.hop.lower()),
        theme::font(13.5),
        theme::TEXT,
    );
    clip.line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0_f32, theme::LINE),
    );
    // Bottom inset keeps square-clipped rows out of the panel's rounded
    // corner arc (same treatment as the country rail scroll).
    let body = Rect::from_min_max(header.left_bottom(), pos2(rect.max.x, rect.max.y - 12.0));
    let hop = ctx.hop;
    let mixnet = ctx.mixnet;
    let current_node = ctx.current_node;
    let active_key = ctx.active_key;
    let active_region_key = ctx.active_region_key;
    let mut staged: Option<String> = None;
    let mut unpinned: Option<String> = None;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(body)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(body.width());
            ui.set_height(body.height());
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical()
                .id_salt("loc-favorites-scroll")
                .max_height(body.height())
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Scroll-viewport width (excludes scrollbar), as above.
                    let row_w = ui.available_width();
                    ui.set_width(row_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for gw in &favorites {
                        let row_h = 52.0;
                        let (row_rect, _) =
                            ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                        let resp = ui.interact(
                            row_rect,
                            Id::new(("loc-favorite-row", &gw.identity_key)),
                            Sense::click(),
                        );
                        let row_clip = clip.with_clip_rect(row_rect);
                        if resp.hovered() {
                            row_clip.rect_filled(
                                row_rect,
                                CornerRadius::ZERO,
                                mix_color(theme::SURFACE, Color32::WHITE, 0.045),
                            );
                        }
                        // Left pin is the unpin button (tooltip on hover).
                        let pin_rect = Rect::from_center_size(
                            pos2(row_rect.left() + 20.0, row_rect.center().y),
                            vec2(30.0, 30.0),
                        );
                        let pin_resp = ui.interact(
                            pin_rect,
                            Id::new(("loc-favorite-unpin", &gw.identity_key)),
                            Sense::click(),
                        );
                        if pin_resp.hovered() {
                            row_clip.rect_filled(pin_rect, CornerRadius::same(8), theme::SURFACE_2);
                        }
                        paint_icon(
                            &row_clip,
                            pin_rect.center(),
                            14.0,
                            Icon::Pin,
                            if pin_resp.hovered() {
                                theme::TEXT
                            } else {
                                theme::ACCENT_STRONG
                            },
                            1.8 * 14.0 / 24.0,
                        );
                        let pin_resp = tooltips::attach_tooltip(pin_resp, "Unpin favorite gateway");
                        let name = widgets::truncate_text(
                            &row_clip,
                            &gw.name,
                            theme::font(13.5),
                            (row_rect.width() - 48.0 - 36.0).max(0.0),
                        );
                        row_clip.text(
                            pos2(row_rect.left() + 38.0, row_rect.center().y - 9.0),
                            Align2::LEFT_CENTER,
                            name,
                            theme::font(13.5),
                            theme::TEXT,
                        );
                        let meta = gw
                            .location
                            .as_ref()
                            .map(|loc| {
                                [
                                    loc.city.clone(),
                                    nodes::country_name(&loc.two_letter_iso_country_code),
                                ]
                                .into_iter()
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · ")
                            })
                            .unwrap_or_default();
                        if !meta.is_empty() {
                            row_clip.text(
                                pos2(row_rect.left() + 38.0, row_rect.center().y + 10.0),
                                Align2::LEFT_CENTER,
                                widgets::truncate_text(
                                    &row_clip,
                                    &meta,
                                    theme::font(11.5),
                                    (row_rect.width() - 48.0 - 36.0).max(0.0),
                                ),
                                theme::font(11.5),
                                theme::TEXT_DIM,
                            );
                        }
                        // Right side: load/status score bars, like gateway rows.
                        paint_score_bars(
                            &row_clip,
                            pos2(row_rect.right() - 24.0, row_rect.center().y),
                            nodes::gateway_score(gw, mixnet),
                        );
                        if pin_resp.clicked() {
                            unpinned = Some(gw.identity_key.clone());
                        } else if resp.clicked() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            staged = Some(gw.identity_key.clone());
                        }
                        if pin_resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                    }
                    ui.add_space(10.0);
                });
        },
    );
    if let Some(id) = unpinned {
        toggle_favorite(ui_state, hop, &id);
    } else if let Some(id) = staged {
        try_stage_node(
            ui_state,
            hop,
            current_node,
            active_key,
            active_region_key,
            LocationNode::Gateway { id },
        );
    }
    true
}

fn paint_rail_empty(painter: &egui::Painter, rect: Rect) {
    let cx = rect.center().x;
    let top = (rect.center().y - 86.0).max(rect.top() + 24.0);
    let icon_rect = Rect::from_min_size(pos2(cx - 26.0, top), vec2(52.0, 52.0));
    painter.rect_filled(icon_rect, CornerRadius::same(16), theme::ACCENT_SOFT);
    paint_icon(
        painter,
        icon_rect.center(),
        26.0,
        Icon::Globe,
        theme::ACCENT_STRONG,
        1.8 * 26.0 / 24.0,
    );
    painter.text(
        pos2(cx, top + 52.0 + 8.0 + 10.0),
        Align2::CENTER_CENTER,
        "Explore locations",
        theme::font(15.0),
        theme::TEXT,
    );
    let body = "Select a dot or a highlighted country on the map to stage it, review its gateways, then apply.";
    let galley = painter.layout(body.to_owned(), theme::font(12.5), theme::TEXT_DIM, 250.0);
    let body_w = galley.size().x;
    painter.galley(
        pos2(cx - body_w * 0.5, top + 52.0 + 8.0 + 20.0 + 8.0),
        galley,
        theme::TEXT_DIM,
    );
}

fn show_apply_bar(
    ui: &mut Ui,
    rect: Rect,
    hop: Hop,
    data: &ApplyBarOwned,
    reconnect: bool,
    busy: bool,
    rail: bool,
) -> (bool, bool) {
    let painter = ui.painter().clone();
    let (fill, border) = if rail {
        (
            mix_color(theme::SURFACE, theme::VIOLET, 0.06),
            mix_color(theme::LINE, theme::VIOLET, 0.35),
        )
    } else {
        (
            mix_color(theme::SURFACE, theme::VIOLET, 0.06),
            mix_color(theme::LINE, theme::VIOLET, 0.32),
        )
    };
    if rail {
        let clip = painter.with_clip_rect(rect);
        clip.rect_filled(
            rect,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 21,
                se: 21,
            },
            fill,
        );
        clip.line_segment(
            [rect.left_top(), rect.right_top()],
            Stroke::new(1.0_f32, border),
        );
    } else {
        painter.rect(
            rect,
            CornerRadius::same(16),
            fill,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
    }
    let eyebrow = format!("Staged {} change", hop.label().to_uppercase());
    let primary_label = if busy {
        "Applying…"
    } else {
        "Apply & reconnect"
    };
    let mut apply = false;
    let mut cancel = false;
    let apply_tip = if reconnect {
        "Apply this selection and reconnect the active tunnel"
    } else {
        "Apply this selection and connect"
    };
    if rail {
        let left = rect.left() + 14.0;
        let right = rect.right() - 14.0;
        let max_w = (right - left).max(0.0);
        painter.text(
            pos2(left, rect.top() + 12.0 + 5.0),
            Align2::LEFT_CENTER,
            eyebrow,
            theme::font(10.5),
            theme::VIOLET,
        );
        let title = widgets::truncate_text(&painter, &data.title, theme::font(13.0), max_w);
        painter.text(
            pos2(left, rect.top() + 12.0 + 18.0 + 8.0),
            Align2::LEFT_CENTER,
            title,
            theme::font(13.0),
            theme::TEXT,
        );
        if !data.detail.is_empty() {
            let detail = widgets::truncate_text(&painter, &data.detail, theme::font(11.5), max_w);
            painter.text(
                pos2(left, rect.top() + 12.0 + 18.0 + 17.0 + 7.0),
                Align2::LEFT_CENTER,
                detail,
                theme::font(11.5),
                theme::TEXT_DIM,
            );
        }
        let actions_rect = Rect::from_min_max(
            pos2(left, rect.bottom() - 12.0 - 30.0),
            pos2(right, rect.bottom() - 12.0),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(actions_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_enabled_ui(!busy, |ui| {
                    if buttons::small_button(ui, "Cancel", ButtonStyle::Ghost).clicked() {
                        cancel = true;
                    }
                    let apply_resp = buttons::small_button(ui, primary_label, ButtonStyle::Primary);
                    if tooltips::attach_tooltip(apply_resp, apply_tip).clicked() {
                        apply = true;
                    }
                });
            },
        );
    } else {
        let inner = rect.shrink2(vec2(14.0, 10.0));
        let primary_w = widgets::text_width(&painter, primary_label, theme::font(12.5)) + 26.0;
        let cancel_w = widgets::text_width(&painter, "Cancel", theme::font(12.5)) + 26.0;
        let actions_w = primary_w + 6.0 + cancel_w;
        let info_right = (inner.right() - actions_w - 10.0).max(inner.left());
        let info_w = (info_right - inner.left()).max(0.0);
        painter.text(
            pos2(inner.left(), inner.top() + 6.0),
            Align2::LEFT_CENTER,
            eyebrow,
            theme::font(10.5),
            theme::VIOLET,
        );
        let title = widgets::truncate_text(&painter, &data.title, theme::font(13.0), info_w);
        painter.text(
            pos2(inner.left(), inner.top() + 21.0),
            Align2::LEFT_CENTER,
            title,
            theme::font(13.0),
            theme::TEXT,
        );
        if !data.detail.is_empty() {
            let detail = widgets::truncate_text(&painter, &data.detail, theme::font(11.5), info_w);
            painter.text(
                pos2(inner.left(), inner.top() + 35.0),
                Align2::LEFT_CENTER,
                detail,
                theme::font(11.5),
                theme::TEXT_DIM,
            );
        }
        let actions_rect = Rect::from_min_max(
            pos2(inner.right() - actions_w, inner.center().y - 15.0),
            pos2(inner.right(), inner.center().y + 15.0),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(actions_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_enabled_ui(!busy, |ui| {
                    let apply_resp = buttons::small_button(ui, primary_label, ButtonStyle::Primary);
                    if tooltips::attach_tooltip(apply_resp, apply_tip).clicked() {
                        apply = true;
                    }
                    if buttons::small_button(ui, "Cancel", ButtonStyle::Ghost).clicked() {
                        cancel = true;
                    }
                });
            },
        );
    }
    (apply, cancel)
}

// ── list view ───────────────────────────────────────────────────────────────

fn show_list_view(
    ui: &mut Ui,
    ui_state: &mut LocationsUi,
    ctx: &mut ScreenCtx<'_>,
    actions: &mut Vec<Action>,
    clear_filters: &mut bool,
) {
    if ui_state.active_code.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui_state.active_code = None;
    }
    let avail = ui.available_rect_before_wrap();
    let height = avail.height().max(320.0);
    let content = Rect::from_min_size(avail.min, vec2(avail.width(), height));
    let show_apply = ctx.apply_data.is_some();
    let apply_h = if show_apply { 54.0 } else { 0.0 };
    let gap = if show_apply { 12.0 } else { 0.0 };
    let list_h = (content.height() - apply_h - gap).max(0.0);
    let list_rect = Rect::from_min_size(content.min, vec2(content.width(), list_h));
    let apply_rect = Rect::from_min_size(
        pos2(content.left(), list_rect.bottom() + gap),
        vec2(content.width(), apply_h),
    );
    let empty_state = ctx.loading_block || ctx.show_empty || !ctx.list_present;
    let mut clicked_apply = false;
    let mut clicked_cancel = false;
    if empty_state {
        let painter = ui.painter().clone();
        painter.rect(
            list_rect,
            CornerRadius::same(20),
            theme::SURFACE,
            Stroke::new(1.0_f32, theme::LINE),
            StrokeKind::Inside,
        );
        if show_state_card(
            ui,
            list_rect.center(),
            ctx.loading_block,
            ctx.filter_active,
            ctx.pref,
            ctx.now,
        ) {
            *clear_filters = true;
        }
    } else {
        let painter = ui.painter().clone();
        let list_clip = painter.with_clip_rect(list_rect);
        list_clip.rect(
            list_rect,
            CornerRadius::same(20),
            theme::SURFACE,
            Stroke::new(1.0_f32, theme::LINE),
            StrokeKind::Inside,
        );
        // Bottom inset: keep square-clipped rows out of the rounded
        // corner arc (same treatment as the rail scrolls).
        let inner = Rect::from_min_max(
            list_rect.min + vec2(1.0, 1.0),
            pos2(list_rect.max.x - 1.0, list_rect.max.y - 13.0),
        );
        let width = inner.width();
        let flags = ctx.flags;
        let gateways = ctx.gateways;
        let groups = ctx.groups;
        let hop = ctx.hop;
        let is_exit = ctx.is_exit;
        let mixnet = ctx.mixnet;
        let active_key = ctx.active_key;
        let active_region_key = ctx.active_region_key;
        let shown_key = ctx.shown_key;
        let current_node = ctx.current_node;

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(width);
                ui.set_height(inner.height());
                ScrollArea::vertical()
                    .id_salt("loc-list-scroll")
                    .max_height(inner.height())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let row_w = ui.available_width();
                        ui.set_width(row_w);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for group in groups {
                            let c_key = nodes::country_key(&group.code);
                            let active = active_key == Some(c_key.as_str());
                            let staged = shown_key == Some(c_key.as_str()) && !active;
                            let expanded =
                                ui_state.active_code.as_deref() == Some(group.code.as_str());
                            let counts = group.counts;

                            // Country row (58 px).
                            let row_h = 58.0;
                            let (row_rect, _) =
                                ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                            let toggle_rect =
                                Rect::from_min_size(row_rect.min, vec2(44.0, row_rect.height()));
                            let pick_rect = Rect::from_min_max(
                                pos2(toggle_rect.right(), row_rect.top()),
                                row_rect.max,
                            );
                            let toggle_resp = ui.interact(
                                toggle_rect,
                                Id::new(("loc-row-toggle", &group.code)),
                                Sense::click(),
                            );
                            let pick_resp = ui.interact(
                                pick_rect,
                                Id::new(("loc-row-pick", &group.code)),
                                Sense::click(),
                            );
                            let row_bg = if staged {
                                mix_color(theme::SURFACE, theme::VIOLET, 0.08)
                            } else if active {
                                mix_color(theme::SURFACE, theme::ACCENT, 0.045)
                            } else if expanded {
                                mix_color(theme::SURFACE, Color32::WHITE, 0.03)
                            } else if pick_resp.hovered() || toggle_resp.hovered() {
                                mix_color(theme::SURFACE, Color32::WHITE, 0.025)
                            } else {
                                theme::SURFACE
                            };
                            list_clip.rect_filled(row_rect, CornerRadius::ZERO, row_bg);
                            if toggle_resp.hovered() {
                                list_clip.rect_filled(
                                    toggle_rect,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                                );
                            }
                            paint_chevron(
                                &list_clip,
                                toggle_rect.center(),
                                15.0,
                                if expanded {
                                    theme::TEXT_2
                                } else if toggle_resp.hovered() {
                                    theme::TEXT
                                } else {
                                    theme::TEXT_DIM
                                },
                                expanded,
                            );
                            let flag_rect = Rect::from_min_size(
                                pos2(pick_rect.left() + 2.0, row_rect.center().y - 10.5),
                                vec2(30.0, 21.0),
                            );
                            paint_flag(&list_clip, flag_rect, &group.code, flags);
                            let name_x = flag_rect.right() + 12.0;
                            let right = pick_rect.right() - 18.0;
                            let count_text = format!(
                                "{} {}",
                                group.filtered.len(),
                                if group.filtered.len() == 1 {
                                    "gateway"
                                } else {
                                    "gateways"
                                }
                            );
                            let count_font = theme::font(12.0);
                            let count_w =
                                widgets::text_width(&list_clip, &count_text, count_font.clone());
                            let count_col = count_w.max(86.0);
                            let mix_w = class_mix_width(&list_clip, counts);
                            let pick_w = pick_state_width(&list_clip, active, staged);
                            let mut x = right;
                            list_clip.text(
                                pos2(x, row_rect.center().y),
                                Align2::RIGHT_CENTER,
                                &count_text,
                                count_font,
                                theme::TEXT_DIM,
                            );
                            x -= count_col;
                            if mix_w > 0.0 {
                                paint_class_mix(&list_clip, x - mix_w, row_rect.center().y, counts);
                                x -= mix_w + 12.0;
                            }
                            if pick_w > 0.0 {
                                paint_pick_state_at(
                                    &list_clip,
                                    pos2(x - pick_w, row_rect.center().y - 9.0),
                                    active,
                                    staged,
                                );
                                x -= pick_w + 12.0;
                            }
                            let name_max = (x - name_x).max(0.0);
                            let name = widgets::truncate_text(
                                &list_clip,
                                &group.name,
                                theme::font(14.0),
                                name_max,
                            );
                            list_clip.text(
                                pos2(name_x, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                name,
                                theme::font(14.0),
                                theme::TEXT,
                            );

                            let toggle_resp = tooltips::attach_tooltip(
                                toggle_resp,
                                if expanded {
                                    "Collapse gateways"
                                } else {
                                    "Show gateways"
                                },
                            );
                            if toggle_resp.clicked() {
                                ui_state.active_code = if expanded {
                                    None
                                } else {
                                    Some(group.code.clone())
                                };
                            }
                            if toggle_resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let pick_tip = if is_exit {
                                format!("Select {} as a whole country for the exit", group.name)
                            } else {
                                format!("Select {} as a whole country for the entry", group.name)
                            };
                            let pick_resp = tooltips::attach_tooltip(pick_resp, pick_tip);
                            if pick_resp.clicked() {
                                try_stage_node(
                                    ui_state,
                                    hop,
                                    current_node,
                                    active_key,
                                    active_region_key,
                                    LocationNode::Country {
                                        code: group.code.clone(),
                                    },
                                );
                            }
                            if pick_resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }

                            // Expanded detail.
                            if expanded {
                                let all_refs: Vec<&Gateway> =
                                    group.all.iter().map(|&index| &gateways[index]).collect();
                                let filtered_refs: Vec<&Gateway> = group
                                    .filtered
                                    .iter()
                                    .map(|&index| &gateways[index])
                                    .collect();
                                let detail_h =
                                    10.0 + regions_height(
                                        &filtered_refs,
                                        &group.code,
                                        &ui_state.collapsed_regions,
                                        true,
                                        hop,
                                    ) + 18.0;
                                let (detail_rect, _) = ui.allocate_exact_size(
                                    vec2(row_w, detail_h.max(40.0)),
                                    Sense::hover(),
                                );
                                list_clip.rect_filled(
                                    detail_rect,
                                    CornerRadius::ZERO,
                                    mix_color(theme::SURFACE, Color32::BLACK, 0.14),
                                );
                                list_clip.line_segment(
                                    [detail_rect.left_top(), detail_rect.right_top()],
                                    Stroke::new(1.0_f32, theme::LINE),
                                );
                                let detail_inner = Rect::from_min_max(
                                    pos2(detail_rect.left() + 60.0, detail_rect.top() + 10.0),
                                    pos2(detail_rect.right() - 18.0, detail_rect.bottom() - 18.0),
                                );
                                let mut staged_event: Option<RegionEvent> = None;
                                ui.scope_builder(
                                    UiBuilder::new()
                                        .max_rect(detail_inner)
                                        .layout(Layout::top_down(Align::Min)),
                                    |ui| {
                                        ui.set_width(detail_inner.width());
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        if let Some(event) = show_country_regions(
                                            ui,
                                            &group.code,
                                            &group.name,
                                            is_exit,
                                            mixnet,
                                            &all_refs,
                                            &filtered_refs,
                                            active_key,
                                            active_region_key,
                                            shown_key,
                                            &mut ui_state.collapsed_regions,
                                            &mut ui_state.favorite_gateways,
                                            flags,
                                            true,
                                            hop,
                                        ) {
                                            staged_event = Some(event);
                                        }
                                    },
                                );
                                if let Some(event) = staged_event {
                                    match event {
                                        RegionEvent::SelectRegion {
                                            country_code,
                                            name,
                                            native,
                                        } => try_stage_region(
                                            ui_state,
                                            hop,
                                            current_node,
                                            active_key,
                                            active_region_key,
                                            &country_code,
                                            &name,
                                            native,
                                        ),
                                        RegionEvent::SelectGateway(id) => try_stage_node(
                                            ui_state,
                                            hop,
                                            current_node,
                                            active_key,
                                            active_region_key,
                                            LocationNode::Gateway { id },
                                        ),
                                        RegionEvent::ToggleFavorite(id) => {
                                            toggle_favorite(ui_state, hop, &id)
                                        }
                                    }
                                }
                            }
                        }
                        ui.add_space(10.0);
                    });
            },
        );
    }

    if let Some(data) = ctx.apply_data {
        let (apply, cancel) = show_apply_bar(
            ui,
            apply_rect,
            ctx.hop,
            data,
            ctx.reconnect,
            ui_state.applying,
            false,
        );
        clicked_apply = apply;
        clicked_cancel = cancel;
    }
    if clicked_cancel && !ui_state.applying {
        ui_state.draft = None;
    }
    if clicked_apply
        && !ui_state.applying
        && let Some(draft) = ctx.active_draft
    {
        actions.push(apply_action_for(draft, ctx.groups, ctx.gateways, ctx.hop));
    }
}

// ── shared country regions / gateways ───────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn show_country_regions(
    ui: &mut Ui,
    country_code: &str,
    _country_name: &str,
    is_exit: bool,
    mixnet: bool,
    all: &[&Gateway],
    filtered: &[&Gateway],
    active_key: Option<&str>,
    active_region_key: Option<&str>,
    shown_key: Option<&str>,
    collapsed_regions: &mut HashSet<String>,
    favorite_gateways: &mut HashSet<String>,
    flags: Option<&FlagAtlas>,
    boxed: bool,
    hop: Hop,
) -> Option<RegionEvent> {
    let painter = ui.painter().clone();
    let width = ui.available_width();
    let regions = nodes::region_groups_refs(filtered);
    let header_h = 36.0;
    let row_h = if boxed { 56.0 } else { 58.0 };
    let block_bg = if boxed {
        mix_color(theme::SURFACE, theme::BG, 0.45)
    } else {
        theme::SURFACE
    };
    let mut event = None;
    for (index, (name, gws)) in regions.iter().enumerate() {
        if boxed && index > 0 {
            ui.add_space(10.0);
        }
        let collapse_key = collapsed_key(hop, country_code, name);
        let collapsed = collapsed_regions.contains(&collapse_key);
        let block_h = header_h
            + if collapsed {
                0.0
            } else {
                gws.len() as f32 * row_h
            };
        let (block_rect, _) = ui.allocate_exact_size(vec2(width, block_h), Sense::hover());
        let clip = painter.with_clip_rect(block_rect);
        if boxed {
            clip.rect(
                block_rect,
                CornerRadius::same(12),
                block_bg,
                Stroke::new(1.0_f32, theme::LINE),
                StrokeKind::Inside,
            );
        } else if index > 0 {
            clip.line_segment(
                [block_rect.left_top(), block_rect.right_top()],
                Stroke::new(1.0_f32, theme::LINE),
            );
        }

        // Native detection uses the unfiltered country gateways, matching
        // legacy `allInRegion`.
        let all_in_region: Vec<&Gateway> = all
            .iter()
            .copied()
            .filter(|gw| nodes::gateway_region_key(gw) == *name)
            .collect();
        let native = nodes::is_native_region(country_code, name, &all_in_region);
        let r_key = nodes::region_key(country_code, name);
        let region_active =
            active_key == Some(r_key.as_str()) || active_region_key == Some(r_key.as_str());
        let region_staged = shown_key == Some(r_key.as_str()) && !region_active;

        let header = Rect::from_min_size(block_rect.min, vec2(block_rect.width(), header_h));
        let header_bg = if region_active {
            mix_color(block_bg, theme::ACCENT, 0.055)
        } else if region_staged {
            mix_color(block_bg, theme::VIOLET, 0.11)
        } else {
            mix_color(block_bg, Color32::WHITE, 0.022)
        };
        clip.rect_filled(
            header,
            if boxed {
                CornerRadius {
                    nw: 11,
                    ne: 11,
                    sw: 0,
                    se: 0,
                }
            } else {
                CornerRadius::ZERO
            },
            header_bg,
        );
        if region_staged {
            clip.rect_filled(
                Rect::from_min_size(header.min, vec2(3.0, header.height())),
                CornerRadius::same(2),
                theme::VIOLET,
            );
        }
        let pick_w = if boxed { 36.0 } else { 38.0 };
        let pick_rect = Rect::from_min_max(pos2(header.right() - pick_w, header.top()), header.max);
        let toggle_rect = Rect::from_min_max(header.min, pos2(pick_rect.left(), header.bottom()));
        let toggle_resp = ui.interact(
            toggle_rect,
            Id::new(("loc-region-toggle", country_code, name)),
            Sense::click(),
        );
        if toggle_resp.hovered() {
            clip.rect_filled(
                toggle_rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            );
        }
        let pad_left = if boxed { 12.0 } else { 14.0 };
        paint_chevron(
            &clip,
            pos2(toggle_rect.left() + pad_left + 6.5, header.center().y),
            13.0,
            if toggle_resp.hovered() {
                theme::TEXT_2
            } else {
                theme::TEXT_DIM
            },
            !collapsed,
        );
        let name_x = toggle_rect.left() + pad_left + 13.0 + 8.0;
        let badge_text = gws.len().to_string();
        let badge_font = theme::font(11.0);
        let badge_w = widgets::text_width(&clip, &badge_text, badge_font.clone()) + 14.0;
        let p_w = pick_state_width(&clip, region_active, region_staged);
        let name_right =
            toggle_rect.right() - 8.0 - if p_w > 0.0 { p_w + 6.0 } else { 0.0 } - badge_w - 8.0;
        let name_max = (name_right - name_x).max(0.0);
        let upper = name.to_uppercase();
        let name_shown = widgets::truncate_text(&clip, &upper, theme::font(11.5), name_max);
        let name_drawn = clip.text(
            pos2(name_x, header.center().y),
            Align2::LEFT_CENTER,
            name_shown,
            theme::font(11.5),
            if region_active {
                theme::TEXT
            } else {
                theme::TEXT_2
            },
        );
        let badge_x = (name_drawn.right() + 8.0).min(name_right);
        badges::paint_badge(
            &clip,
            pos2(badge_x, header.center().y - 9.0),
            &badge_text,
            BadgeTone::Neutral,
            18.0,
            11.0,
            7.0,
        );
        if p_w > 0.0 {
            paint_pick_state_at(
                &clip,
                pos2(toggle_rect.right() - 8.0 - p_w, header.center().y - 9.0),
                region_active,
                region_staged,
            );
        }
        let toggle_tip = if collapsed {
            format!("Show gateways in {name}")
        } else {
            format!("Hide gateways in {name}")
        };
        let toggle_resp = tooltips::attach_tooltip(toggle_resp, toggle_tip);
        if toggle_resp.clicked() {
            if collapsed_regions.contains(&collapse_key) {
                collapsed_regions.remove(&collapse_key);
            } else {
                collapsed_regions.insert(collapse_key);
            }
        }
        if toggle_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let pick_resp = ui.interact(
            pick_rect,
            Id::new(("loc-region-pick", country_code, name)),
            Sense::click(),
        );
        let pick_hovered = pick_resp.hovered();
        if pick_hovered {
            clip.rect_filled(
                pick_rect,
                CornerRadius {
                    nw: 0,
                    ne: if boxed { 11 } else { 0 },
                    sw: 0,
                    se: 0,
                },
                Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            );
        }
        let pick_color = if region_active {
            theme::ACCENT
        } else if region_staged {
            theme::VIOLET
        } else if pick_hovered {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        };
        paint_icon(
            &clip,
            pick_rect.center(),
            15.0,
            Icon::Target,
            pick_color,
            1.8 * 15.0 / 24.0,
        );
        let pick_tip = if native {
            format!("Select {name} as the {} region", hop.lower())
        } else {
            format!("Select a random gateway in {name} for the {}", hop.lower())
        };
        let pick_resp = tooltips::attach_tooltip(pick_resp, pick_tip);
        if pick_resp.clicked() && event.is_none() {
            event = Some(RegionEvent::SelectRegion {
                country_code: country_code.to_owned(),
                name: name.clone(),
                native,
            });
        }
        if pick_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if !collapsed {
            for (row_index, gw) in gws.iter().enumerate() {
                let row_rect = Rect::from_min_size(
                    pos2(
                        block_rect.left(),
                        header.bottom() + row_index as f32 * row_h,
                    ),
                    vec2(block_rect.width(), row_h),
                );
                let g_key = nodes::gateway_key(&gw.identity_key);
                let active = active_key == Some(g_key.as_str());
                let staged = shown_key == Some(g_key.as_str()) && !active;
                let row_resp = ui.interact(
                    row_rect,
                    Id::new(("loc-gw-row", country_code, &gw.identity_key)),
                    Sense::click(),
                );
                let row_hovered = row_resp.hovered();
                let row_bg = if active {
                    mix_color(block_bg, theme::ACCENT, 0.06)
                } else if staged {
                    mix_color(block_bg, theme::VIOLET, 0.10)
                } else if row_hovered {
                    mix_color(block_bg, Color32::WHITE, 0.045)
                } else {
                    block_bg
                };
                clip.rect_filled(row_rect, CornerRadius::ZERO, row_bg);
                clip.line_segment(
                    [row_rect.left_top(), row_rect.right_top()],
                    Stroke::new(1.0_f32, theme::LINE),
                );
                if staged {
                    clip.rect_filled(
                        Rect::from_min_size(row_rect.min, vec2(3.0, row_rect.height())),
                        CornerRadius::same(2),
                        theme::VIOLET,
                    );
                }
                let pad_x = if boxed { 12.0 } else { 14.0 };
                let pad_top = if boxed { 10.0 } else { 11.0 };
                let right = row_rect.right() - pad_x;
                let left = row_rect.left() + pad_x;
                let pick_w = pick_state_width(&clip, active, staged);
                let score_w = 18.0;
                let pick_left = right - pick_w;
                let score_right = pick_left - if pick_w > 0.0 { 6.0 } else { 0.0 };
                let score_left = score_right - score_w;
                // Reserve room for the favorite (pin) toggle left of the score.
                let main_right = score_left - 9.0 - 34.0;
                let main_w = (main_right - left).max(0.0);

                let name_y = row_rect.top() + pad_top + 9.5;
                let meta_y = row_rect.top() + pad_top + 17.0 + 3.0 + 8.5;
                let (badge_label, badge_tone) = match nodes::gateway_class(gw) {
                    NodeClass::Residential => ("Residential", BadgeTone::Residential),
                    NodeClass::Datacenter => ("Datacenter", BadgeTone::Datacenter),
                    NodeClass::Unknown => ("Unknown", BadgeTone::Unknown),
                };
                let badge_w = badges::badge_width(&clip, badge_label, 11.0, 6.0);
                let name_max = (main_w - badge_w - 6.0).max(0.0);
                let gw_name = widgets::truncate_text(&clip, &gw.name, theme::font(13.5), name_max);
                let name_drawn = clip.text(
                    pos2(left, name_y),
                    Align2::LEFT_CENTER,
                    gw_name,
                    theme::font(13.5),
                    theme::TEXT,
                );
                badges::paint_badge(
                    &clip,
                    pos2(
                        (name_drawn.right() + 6.0).min(main_right - badge_w),
                        name_drawn.center().y - 9.0,
                    ),
                    badge_label,
                    badge_tone,
                    18.0,
                    11.0,
                    6.0,
                );
                // Meta line: city · id · ASN · load/uptime.
                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(loc) = gw.location.as_ref()
                    && !loc.city.is_empty()
                {
                    meta_parts.push(loc.city.clone());
                }
                meta_parts.push(gw.identity_key.chars().take(10).collect());
                if let Some(loc) = gw.location.as_ref()
                    && let Some(asn) = loc.asn.as_ref()
                {
                    meta_parts.push(format!("{} ({})", asn.name, asn.asn));
                }
                if let Some(perf) = gw.performance.as_ref() {
                    meta_parts.push(format!("load {}", nodes::score_label(Some(perf.load))));
                    meta_parts.push(format!(
                        "{}% up",
                        (perf.uptime_percentage_last_24_hours * 100.0).round() as i32
                    ));
                }
                let meta = widgets::truncate_text(
                    &clip,
                    &meta_parts.join(" · "),
                    theme::font(11.5),
                    main_w,
                );
                let meta_drawn = clip.text(
                    pos2(left, meta_y),
                    Align2::LEFT_CENTER,
                    meta,
                    theme::font(11.5),
                    theme::TEXT_DIM,
                );
                // Right-side elements center on the measured two-line text
                // block (name rect top .. meta rect bottom), not the row
                // rect: font metrics make glyph centers differ from the
                // logical anchors, which read as vertical misalignment.
                let block_center_y = (name_drawn.top() + meta_drawn.bottom()) * 0.5;
                let score = nodes::gateway_score(gw, mixnet);
                paint_score_bars(
                    &clip,
                    pos2(score_left + score_w * 0.5, block_center_y),
                    score,
                );
                if pick_w > 0.0 {
                    paint_pick_state_at(
                        &clip,
                        pos2(pick_left, block_center_y - 9.0),
                        active,
                        staged,
                    );
                }
                // Favorite (pin) toggle for this gateway.
                let fav_key = favorite_key(hop, &gw.identity_key);
                let is_fav = favorite_gateways.contains(&fav_key);
                let star_rect = Rect::from_center_size(
                    pos2(score_left - 9.0 - 15.0, block_center_y),
                    vec2(30.0, 30.0),
                );
                let star_resp = ui.interact(
                    star_rect,
                    Id::new(("loc-gw-favorite", country_code, &gw.identity_key)),
                    Sense::click(),
                );
                if star_resp.hovered() {
                    clip.rect_filled(star_rect, CornerRadius::same(8), theme::SURFACE_2);
                }
                paint_icon(
                    &clip,
                    star_rect.center(),
                    15.0,
                    Icon::Pin,
                    if is_fav {
                        theme::ACCENT_STRONG
                    } else if star_resp.hovered() {
                        theme::TEXT
                    } else {
                        theme::TEXT_DIM
                    },
                    1.8 * 15.0 / 24.0,
                );
                let star_resp = tooltips::attach_tooltip(
                    star_resp,
                    if is_fav {
                        "Unpin favorite gateway"
                    } else {
                        "Pin as favorite gateway"
                    },
                );
                if star_resp.clicked() && event.is_none() {
                    event = Some(RegionEvent::ToggleFavorite(gw.identity_key.clone()));
                }
                if star_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let row_tip = if is_exit {
                    format!("Select {} as the exit gateway", gw.name)
                } else {
                    format!("Select {} as the entry gateway", gw.name)
                };
                let row_resp = tooltips::attach_tooltip(row_resp, row_tip);
                if row_resp.clicked() && event.is_none() {
                    event = Some(RegionEvent::SelectGateway(gw.identity_key.clone()));
                }
                if row_hovered {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
            }
        }
    }
    let _ = flags;
    event
}

fn regions_height(
    filtered: &[&Gateway],
    country_code: &str,
    collapsed: &HashSet<String>,
    boxed: bool,
    hop: Hop,
) -> f32 {
    let groups = nodes::region_groups_refs(filtered);
    let header_h = 36.0;
    let row_h = if boxed { 56.0 } else { 58.0 };
    let mut total = 0.0;
    for (index, (name, gws)) in groups.iter().enumerate() {
        let key = collapsed_key(hop, country_code, name);
        let is_collapsed = collapsed.contains(&key);
        total += header_h
            + if is_collapsed {
                0.0
            } else {
                gws.len() as f32 * row_h
            };
        if boxed && index + 1 < groups.len() {
            total += 10.0;
        }
    }
    total
}

// ── small painted widgets/helpers ───────────────────────────────────────────

fn mix_color(bg: Color32, fg: Color32, alpha: f32) -> Color32 {
    crate::widgets::mix(bg, fg, alpha)
}

fn paint_flag(painter: &egui::Painter, rect: Rect, code: &str, flags: Option<&FlagAtlas>) {
    let painted = flags.is_some_and(|atlas| atlas.paint(painter, rect, code));
    if painted {
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_FLAG),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 31)),
            StrokeKind::Inside,
        );
    } else {
        let (bg, fg) = BadgeTone::Unknown.colors();
        painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_FLAG), bg);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "?",
            theme::font(11.0),
            fg,
        );
    }
}

fn pick_state_width(painter: &egui::Painter, active: bool, staged: bool) -> f32 {
    if !active && !staged {
        return 0.0;
    }
    // "Configured" (daemon config), not "Active" (live tunnel).
    let label = if active { "Configured" } else { "Staged" };
    let text_w = widgets::text_width(painter, label, theme::font(11.0));
    14.0 + 11.0 + 4.0 + text_w
}

fn paint_pick_state_at(
    painter: &egui::Painter,
    top_left: Pos2,
    active: bool,
    staged: bool,
) -> Rect {
    if !active && !staged {
        return Rect::NOTHING;
    }
    let (label, tone) = if active {
        ("Configured", BadgeTone::Neutral)
    } else {
        ("Staged", BadgeTone::Staged)
    };
    let text_w = widgets::text_width(painter, label, theme::font(11.0));
    let width = 14.0 + 11.0 + 4.0 + text_w;
    let rect = Rect::from_min_size(top_left, vec2(width, 18.0));
    let (bg, fg) = tone.colors();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_BADGE), bg);
    paint_icon(
        painter,
        pos2(rect.left() + 7.0 + 5.5, rect.center().y),
        11.0,
        Icon::Check,
        fg,
        1.8 * 11.0 / 24.0,
    );
    painter.text(
        pos2(rect.left() + 7.0 + 11.0 + 4.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(11.0),
        fg,
    );
    rect
}

fn class_mix_width(painter: &egui::Painter, counts: ClassCounts) -> f32 {
    let mut parts: Vec<String> = Vec::new();
    if counts.residential > 0 {
        parts.push(format!("{} Res", counts.residential));
    }
    if counts.datacenter > 0 {
        parts.push(format!("{} DC", counts.datacenter));
    }
    if counts.unknown > 0 {
        parts.push(format!("{} Unk", counts.unknown));
    }
    if parts.is_empty() {
        return 0.0;
    }
    let font = theme::font(11.0);
    let sum: f32 = parts
        .iter()
        .map(|text| 14.0 + 6.0 + 5.0 + widgets::text_width(painter, text, font.clone()))
        .sum();
    sum + 5.0 * (parts.len() - 1) as f32
}

fn paint_class_mix(painter: &egui::Painter, left: f32, center_y: f32, counts: ClassCounts) {
    let font = theme::font(11.0);
    let mut chips: Vec<(String, Color32, Color32)> = Vec::new();
    if counts.residential > 0 {
        chips.push((
            format!("{} Res", counts.residential),
            theme::ACCENT_SOFT,
            theme::ACCENT_STRONG,
        ));
    }
    if counts.datacenter > 0 {
        chips.push((
            format!("{} DC", counts.datacenter),
            theme::INFO_SOFT,
            theme::INFO,
        ));
    }
    if counts.unknown > 0 {
        chips.push((
            format!("{} Unk", counts.unknown),
            mix_color(theme::SURFACE, Color32::WHITE, 0.05),
            theme::TEXT_DIM,
        ));
    }
    let mut x = left;
    for (text, bg, fg) in chips {
        let text_w = widgets::text_width(painter, &text, font.clone());
        let w = 14.0 + 6.0 + 5.0 + text_w;
        let rect = Rect::from_min_size(pos2(x, center_y - 10.0), vec2(w, 20.0));
        painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_BADGE), bg);
        painter.circle_filled(pos2(rect.left() + 7.0 + 3.0, center_y), 3.0, fg);
        painter.text(
            pos2(rect.left() + 7.0 + 6.0 + 5.0, center_y),
            Align2::LEFT_CENTER,
            text,
            font.clone(),
            fg,
        );
        x += w + 5.0;
    }
}

fn paint_score_bars(painter: &egui::Painter, center: Pos2, score: Option<Score>) {
    let on = nodes::score_bars(score);
    let color = if matches!(score, Some(Score::Low)) {
        theme::WARN
    } else {
        theme::ACCENT
    };
    let heights = [4.0, 7.0, 10.0, 12.0];
    let left = center.x - 9.0;
    let bottom = center.y + 6.0;
    for (i, height) in heights.iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(left + i as f32 * 5.0, bottom - *height),
            vec2(3.0, *height),
        );
        let fill = if i < on {
            color
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 36)
        };
        painter.rect_filled(rect, CornerRadius::same(1), fill);
    }
}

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

/// Segmented control that reports clicks on the active segment too (legacy
/// hop/view buttons call `changeHop`/`changeView` even when already active).
fn segmented_click(
    ui: &mut Ui,
    id_salt: &str,
    options: &[(&str, Option<Icon>)],
    selected: usize,
) -> Option<usize> {
    let painter = ui.painter();
    let font = theme::font(13.0);
    let pad = 3.0;
    let gap = 2.0;
    let button_h = 30.0;
    let mut width = 1.0 + pad * 2.0;
    for (i, (label, icon)) in options.iter().enumerate() {
        width += widgets::text_width(painter, label, font.clone()) + 26.0;
        if icon.is_some() {
            width += 14.0 + 6.0;
        }
        if i + 1 < options.len() {
            width += gap;
        }
    }
    width += 1.0;
    let size = vec2(width, button_h + pad * 2.0 + 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(10),
        theme::BG_ELEVATED,
        Stroke::new(1.0_f32, theme::LINE),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 1.0 + pad;
    let button_y = rect.top() + 1.0 + pad;
    let mut clicked = None;
    for (index, (label, icon)) in options.iter().enumerate() {
        let mut w = widgets::text_width(painter, label, font.clone()) + 26.0;
        if icon.is_some() {
            w += 14.0 + 6.0;
        }
        let seg_rect = Rect::from_min_size(pos2(x, button_y), vec2(w, button_h));
        let response = ui.interact(
            seg_rect,
            ui.make_persistent_id(("segmented-click", id_salt, index)),
            Sense::click(),
        );
        let active = index == selected;
        let hovered = response.hovered();
        if active {
            painter.rect_filled(
                seg_rect,
                CornerRadius::same(theme::RADIUS_SEGMENT),
                theme::SURFACE_2,
            );
            // `.segmented button.active { box-shadow: 0 1px 0 rgba(255,255,255,.04) inset }`
            let y = seg_rect.top() + 1.0;
            painter.line_segment(
                [
                    pos2(seg_rect.left() + 8.0, y),
                    pos2(seg_rect.right() - 8.0, y),
                ],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 10)),
            );
        }
        let fg = if active || hovered {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        };
        let text_w = widgets::text_width(painter, label, font.clone());
        let icon_w = if icon.is_some() { 14.0 + 6.0 } else { 0.0 };
        let group_w = icon_w + text_w;
        let start_x = seg_rect.center().x - group_w * 0.5;
        if let Some(icon) = icon {
            paint_icon(
                painter,
                pos2(start_x + 7.0, seg_rect.center().y),
                14.0,
                *icon,
                fg,
                1.8 * 14.0 / 24.0,
            );
        }
        painter.text(
            pos2(start_x + icon_w, seg_rect.center().y),
            Align2::LEFT_CENTER,
            *label,
            font.clone(),
            fg,
        );
        if response.clicked() {
            clicked = Some(index);
        }
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        x += w + gap;
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use crate::bridge::BridgeEvent;
    use crate::nodes::RegionDraft;
    use nym_vpn_lib_types::VpnServiceConfig;

    #[test]
    fn collapsed_and_favorite_keys_are_per_hop_and_toggle() {
        assert_ne!(
            collapsed_key(Hop::Entry, "US", "California"),
            collapsed_key(Hop::Exit, "US", "California")
        );
        let mut ui = LocationsUi::default();
        toggle_favorite(&mut ui, Hop::Exit, "gw1");
        assert!(
            ui.favorite_gateways
                .contains(&favorite_key(Hop::Exit, "gw1"))
        );
        assert!(
            !ui.favorite_gateways
                .contains(&favorite_key(Hop::Entry, "gw1"))
        );
        toggle_favorite(&mut ui, Hop::Exit, "gw1");
        assert!(ui.favorite_gateways.is_empty());
    }

    fn gateway_with(id: &str, code: &str, region: &str, city: &str) -> Gateway {
        Gateway {
            identity_key: id.to_owned(),
            name: id.to_owned(),
            description: None,
            location: Some(nym_vpn_lib_types::Location {
                two_letter_iso_country_code: code.to_owned(),
                latitude: 0.0,
                longitude: 0.0,
                city: city.to_owned(),
                region: region.to_owned(),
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

    #[test]
    fn derive_groups_counts_cover_unfiltered_country() {
        use nym_vpn_lib_types::{Asn, AsnKind};
        let mut res = gateway_with("res1", "US", "", "NYC");
        res.location.as_mut().unwrap().asn = Some(Asn {
            asn: "AS1".to_owned(),
            name: "ResISP".to_owned(),
            kind: AsnKind::Residential,
        });
        let mut dc = gateway_with("dc1", "US", "", "NYC");
        dc.location.as_mut().unwrap().asn = Some(Asn {
            asn: "AS2".to_owned(),
            name: "HostCo".to_owned(),
            kind: AsnKind::Other,
        });
        let derived = derive_groups(&[res, dc], false, ExitClass::Residential, "");
        assert_eq!(derived.groups.len(), 1);
        let group = &derived.groups[0];
        assert_eq!(group.filtered.len(), 1, "filter keeps only residential");
        assert_eq!(group.counts.residential, 1);
        assert_eq!(
            group.counts.datacenter, 1,
            "class mix counts the whole country, not the filtered view"
        );
    }

    fn drain_commands(
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::bridge::Outgoing>,
    ) -> Vec<crate::bridge::Command> {
        let mut out = Vec::new();
        while let Ok(outgoing) = commands.try_recv() {
            out.push(outgoing.command);
        }
        out
    }

    fn complete_apply_ok(
        app: &mut NymLiteApp,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::bridge::Outgoing>,
    ) -> Vec<RequestId> {
        let mut ids = Vec::new();
        while let Some(id) = app
            .locations_ui
            .pending_apply
            .as_ref()
            .map(|pending| pending.current_id)
        {
            ids.push(id);
            let _ = drain_commands(commands);
            assert!(handle_command_result(
                app,
                id,
                "Set exit",
                &Ok(CommandOutput::Unit)
            ));
        }
        let _ = drain_commands(commands);
        ids
    }

    #[test]
    fn apply_exit_country_orders_point_first_and_class_failure_keeps_node() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        });
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        assert!(app.locations_ui.applying);
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Country { .. })
        ));
        let first_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            first_id,
            "Set exit",
            &Ok(CommandOutput::Unit)
        ));
        // The class command is only sent after the node command succeeds.
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitClass(ExitClass::Residential)
        ));
        let second_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            second_id,
            "Set exit class",
            &Err("boom".to_owned())
        ));
        assert!(!app.locations_ui.applying);
        assert!(app.locations_ui.pending_apply.is_none());
        // The node already committed, so it stays applied; the draft is
        // preserved and the class failure is reported.
        assert!(app.locations_ui.draft.is_some());
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Country { .. }
        ));
        assert!(app.notice.is_some());
    }

    #[test]
    fn apply_explicit_exit_detaches_then_clears_class_and_success_clears_draft() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.config.as_mut().unwrap().residential_exit = true;
        app.exit_class_pref = ExitClass::Residential;
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Random,
            region: None,
        });
        apply_location(&mut app, Hop::Exit, LocationNode::Random, None);
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Random)
        ));
        let first_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            first_id,
            "Set exit",
            &Ok(CommandOutput::Unit)
        ));
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(queued[0], Command::SetExitClass(ExitClass::Any)));
        let second_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            second_id,
            "Set exit class",
            &Ok(CommandOutput::Unit)
        ));
        assert!(!app.locations_ui.applying);
        assert!(app.locations_ui.draft.is_none());
    }

    #[test]
    fn pref_lines_roundtrip_view_mode_and_region_marks() {
        let mut ui = LocationsUi::default();
        ui.apply_pref_lines(&[
            "view_mode=list".to_owned(),
            "region_mark=exit:gw-1:US:California".to_owned(),
            "region_mark=entry:gw-2:DE:Bavaria:North".to_owned(),
            "collapsed=exit:US:California".to_owned(),
            "favorite=exit:gw-9".to_owned(),
        ]);
        assert_eq!(ui.view_mode, ViewMode::List);
        assert_eq!(
            ui.client_regions.get(&Hop::Exit),
            Some(&ClientRegionMark {
                gateway_id: "gw-1".to_owned(),
                country_code: "US".to_owned(),
                region: "California".to_owned(),
            })
        );
        // Region names may contain ':' (split into at most 4 parts).
        assert_eq!(
            ui.client_regions
                .get(&Hop::Entry)
                .map(|m| m.region.as_str()),
            Some("Bavaria:North")
        );

        let lines = ui.build_pref_lines(&[]);
        let mut restored = LocationsUi::default();
        restored.apply_pref_lines(&lines);
        assert_eq!(restored.view_mode, ViewMode::List);
        assert_eq!(restored.client_regions, ui.client_regions);
        assert_eq!(restored.collapsed_regions, ui.collapsed_regions);
        assert_eq!(restored.favorite_gateways, ui.favorite_gateways);
    }

    #[test]
    fn pref_lines_ignore_malformed_entries() {
        let mut ui = LocationsUi::default();
        ui.apply_pref_lines(&[
            "view_mode=banana".to_owned(),
            "region_mark=sideways:gw:US:CA".to_owned(),
            "region_mark=exit::US:CA".to_owned(),
            "region_mark=exit:gw".to_owned(),
            "nonsense".to_owned(),
            "unknown_key=whatever".to_owned(),
        ]);
        assert_eq!(ui.view_mode, ViewMode::Map);
        assert!(ui.client_regions.is_empty());
    }

    #[test]
    fn pref_writers_preserve_each_others_lines() {
        // LocationsUi writer keeps exit_history + exit_class lines verbatim.
        let ui = LocationsUi::default();
        let preserved = vec![
            "exit_history=us:123".to_owned(),
            "exit_class=residential".to_owned(),
        ];
        let lines = ui.build_pref_lines(&preserved);
        assert!(lines.contains(&"exit_history=us:123".to_owned()));
        assert!(lines.contains(&"exit_class=residential".to_owned()));
        assert!(lines.contains(&"view_mode=map".to_owned()));

        // Exit-class writer keeps everything else, replacing its own line.
        let swapped = with_exit_class_line(&lines, ExitClass::Datacenter);
        assert!(swapped.contains(&"exit_class=datacenter".to_owned()));
        assert!(!swapped.contains(&"exit_class=residential".to_owned()));
        assert!(swapped.contains(&"exit_history=us:123".to_owned()));
        assert!(swapped.contains(&"view_mode=map".to_owned()));
        assert_eq!(exit_class_from_lines(&swapped), Some(ExitClass::Datacenter));
        assert_eq!(exit_class_from_lines(&[]), None);
        assert_eq!(
            exit_class_from_lines(&["exit_class=garbage".to_owned()]),
            None
        );

        // Reset-used writer round-trips and preserves other writers' lines.
        let with_reset = with_reset_used_line(&swapped, true);
        assert!(with_reset.contains(&"reset_used_on_refresh=1".to_owned()));
        assert!(with_reset.contains(&"exit_class=datacenter".to_owned()));
        assert!(reset_used_from_lines(&with_reset));
        let cleared = with_reset_used_line(&with_reset, false);
        assert!(cleared.contains(&"reset_used_on_refresh=0".to_owned()));
        assert!(!reset_used_from_lines(&cleared));
        assert!(!reset_used_from_lines(&[]));
    }

    #[test]
    fn client_region_apply_stores_mark_and_marks_region_origin() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let gw = "11111111111111111111111111111111";
        let mark = ClientRegionMark {
            gateway_id: gw.into(),
            country_code: "DE".into(),
            region: "Hesse".into(),
        };
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Gateway { id: gw.into() },
            Some(mark.clone()),
        );
        complete_apply_ok(&mut app, &mut commands);
        assert_eq!(app.locations_ui.client_regions.get(&Hop::Exit), Some(&mark));
        let current = LocationNode::Gateway { id: gw.into() };
        assert_eq!(
            nodes::active_region_key(Some(&current), Some(&mark)),
            Some("region:de:Hesse".to_owned())
        );
        // Switching to a whole country clears the region mark.
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "FR".into() },
            None,
        );
        complete_apply_ok(&mut app, &mut commands);
        assert!(!app.locations_ui.client_regions.contains_key(&Hop::Exit));
    }

    #[test]
    fn set_exit_class_failure_after_point_keeps_committed_node() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        });
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Country { .. })
        ));
        let id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            id,
            "Set exit",
            &Ok(CommandOutput::Unit)
        ));
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitClass(ExitClass::Residential)
        ));
        let id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            id,
            "Set exit class",
            &Err("class failed".to_owned())
        ));
        assert!(drain_commands(&mut commands).is_empty());
        assert!(!app.locations_ui.applying);
        assert!(app.locations_ui.pending_apply.is_none());
        assert!(app.locations_ui.draft.is_some());
        // The point already committed: it stays applied despite the class failure.
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Country { .. }
        ));
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(app.notice.is_some());
    }

    #[test]
    fn set_exit_point_failure_does_not_send_set_exit_class_any() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.config.as_mut().unwrap().residential_exit = true;
        app.exit_class_pref = ExitClass::Residential;
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Random,
            region: None,
        });
        apply_location(&mut app, Hop::Exit, LocationNode::Random, None);
        let queued = drain_commands(&mut commands);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Random)
        ));
        let id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            id,
            "Set exit",
            &Err("node failed".to_owned())
        ));
        assert!(
            drain_commands(&mut commands).is_empty(),
            "SetExitClass(Any) must not be sent after SetExitPoint fails"
        );
        assert!(!app.locations_ui.applying);
        assert!(app.locations_ui.pending_apply.is_none());
        assert!(app.locations_ui.draft.is_some());
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Auto { .. }
        ));
        assert!(app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.notice.is_some());
    }

    #[test]
    fn rollback_does_not_overwrite_newer_authoritative_config_event() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Random,
            region: None,
        });
        apply_location(&mut app, Hop::Exit, LocationNode::Random, None);
        let _ = drain_commands(&mut commands);
        let id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        let revision = app.config_revision();

        // Drive a real `BridgeEvent::Config` through `apply_config` (different
        // exit) while the apply is in flight; the revision bumps.
        let mut authoritative = (**app.config.as_ref().unwrap()).clone();
        authoritative.exit_point = ExitPoint::Country {
            two_letter_iso_country_code: "FR".into(),
        };
        events
            .send(BridgeEvent::Config(Box::new(authoritative)))
            .unwrap();
        app.pump_bridge();
        assert!(app.config_revision() > revision);

        assert!(handle_command_result(
            &mut app,
            id,
            "Set exit",
            &Err("late failure".to_owned())
        ));
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Country { .. }
        ));
        assert_eq!(
            match &app.config.as_ref().unwrap().exit_point {
                ExitPoint::Country {
                    two_letter_iso_country_code,
                } => two_letter_iso_country_code.as_str(),
                _ => "",
            },
            "FR"
        );
        assert!(app.locations_ui.draft.is_some());
    }

    #[test]
    fn authoritative_config_with_same_values_still_prevents_rollback() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Random,
            region: None,
        });
        apply_location(&mut app, Hop::Exit, LocationNode::Random, None);
        let _ = drain_commands(&mut commands);
        let id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        let revision = app.config_revision();

        // A real config event with the same values as the optimistic snapshot
        // still bumps the revision and means the daemon is authoritative.
        let same = (**app.config.as_ref().unwrap()).clone();
        events.send(BridgeEvent::Config(Box::new(same))).unwrap();
        app.pump_bridge();
        assert!(app.config_revision() > revision);
        assert!(handle_command_result(
            &mut app,
            id,
            "Set exit",
            &Err("late failure".to_owned())
        ));
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Random
        ));
        assert!(app.locations_ui.draft.is_some());
    }

    #[test]
    fn class_toggle_during_in_flight_apply_is_blocked_and_draft_stays_live() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let draft = DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        };
        app.locations_ui.draft = Some(draft.clone());
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        let queued = drain_commands(&mut commands);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Country { .. })
        ));
        let apply_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Country { .. }
        ));

        // Class toggles are serialized with the in-flight apply: blocked with
        // a notice, no command queued, no optimistic flag mutation and no
        // pending_class overwrite.
        set_exit_class(&mut app, ExitClass::Residential);
        assert!(drain_commands(&mut commands).is_empty());
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.locations_ui.pending_class.is_none());
        assert_eq!(
            app.notice.as_ref().map(|n| n.text.as_str()),
            Some("Wait for the location change to finish.")
        );
        let revision = app.config_revision();

        // Apply failure still restores the exit point and keeps the draft.
        assert!(handle_command_result(
            &mut app,
            apply_id,
            "Set exit",
            &Err("apply failed".to_owned())
        ));
        assert_eq!(app.config_revision(), revision);
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Auto { .. }
        ));
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert_eq!(app.exit_class_pref, ExitClass::Any);
        let active_key = LocationNode::from_exit(&app.config.as_ref().unwrap().exit_point).key();
        assert!(
            draft.is_live(Hop::Exit, Some(&active_key), None),
            "draft must stay live after the failed apply"
        );
        assert_eq!(app.locations_ui.draft, Some(draft));
        assert!(app.notice.is_some());
    }

    #[test]
    fn hop_switch_during_in_flight_apply_is_blocked_and_keeps_applying() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        let draft = DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        };
        app.locations_ui.draft = Some(draft.clone());
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        let _ = drain_commands(&mut commands);
        assert!(app.locations_ui.applying);

        assert!(!change_hop(&mut app, Hop::Entry));
        assert_eq!(app.locations_hop, Hop::Exit);
        assert!(app.locations_ui.applying);
        assert!(app.locations_ui.pending_apply.is_some());
        assert_eq!(app.locations_ui.draft, Some(draft));
        assert!(
            app.notice.is_some(),
            "blocked hop click must surface notice"
        );

        // Another Apply request while pending stays inert and sends nothing.
        apply_location(&mut app, Hop::Entry, LocationNode::Random, None);
        assert!(drain_commands(&mut commands).is_empty());
        assert!(app.locations_ui.applying);

        // Even an external hop change keeps `applying` tied to pending_apply.
        app.locations_hop = Hop::Entry;
        note_hop(&mut app.locations_ui, Hop::Entry);
        assert!(app.locations_ui.applying);
        assert!(app.locations_ui.pending_apply.is_some());
    }

    #[test]
    fn pin_success_class_failure_keeps_region_mark() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.config.as_mut().unwrap().residential_exit = true;
        let gw = "11111111111111111111111111111111";
        let mark = ClientRegionMark {
            gateway_id: gw.into(),
            country_code: "DE".into(),
            region: "Hesse".into(),
        };
        app.locations_ui.draft = Some(DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Gateway { id: gw.into() },
            region: Some(RegionDraft {
                country_code: "DE".into(),
                name: "Hesse".into(),
                native: false,
            }),
        });
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Gateway { id: gw.into() },
            Some(mark.clone()),
        );
        let queued = drain_commands(&mut commands);
        assert!(matches!(
            queued[0],
            Command::SetExitPoint(ExitPoint::Gateway { .. })
        ));
        let first_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            first_id,
            "Set exit",
            &Ok(CommandOutput::Unit)
        ));
        let queued = drain_commands(&mut commands);
        assert!(matches!(queued[0], Command::SetExitClass(ExitClass::Any)));
        let second_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;
        assert!(handle_command_result(
            &mut app,
            second_id,
            "Set exit class",
            &Err("class failed".to_owned())
        ));
        // Per-portion rollback: the pin command succeeded, so only the failed
        // class portion (flags) reverts; the accepted exit stays in place.
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Gateway { .. }
        ));
        assert!(app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert_eq!(app.locations_ui.client_regions.get(&Hop::Exit), Some(&mark));
        assert!(app.locations_ui.draft.is_some());
        assert!(app.notice.is_some());
    }

    #[test]
    fn exit_class_failure_restores_saved_pref_when_flags_differ() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        // Saved preference can diverge from daemon flags after returning from
        // a random/pinned exit; rollback must restore the saved pref exactly.
        app.exit_class_pref = ExitClass::Residential;
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);

        set_exit_class(&mut app, ExitClass::Datacenter);
        assert_eq!(app.exit_class_pref, ExitClass::Datacenter);
        assert!(app.config.as_ref().unwrap().datacenter_exit);
        let request = commands.try_recv().expect("SetExitClass queued");
        assert!(matches!(
            request.command,
            Command::SetExitClass(ExitClass::Datacenter)
        ));

        assert!(handle_command_result(
            &mut app,
            request.id,
            "Set exit class",
            &Err("boom".to_owned())
        ));
        assert_eq!(
            app.exit_class_pref,
            ExitClass::Residential,
            "failed class change must restore the saved pref, not flags-derived Any"
        );
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.locations_ui.pending_class.is_none());
        assert!(app.notice.is_some());
    }

    #[test]
    fn exit_class_bridge_unavailable_restores_saved_pref() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;
        app.bridge = None;

        set_exit_class(&mut app, ExitClass::Datacenter);
        assert_eq!(
            app.exit_class_pref,
            ExitClass::Residential,
            "bridge-unavailable rollback must restore the saved pref"
        );
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(app.locations_ui.pending_class.is_none());
        assert!(drain_commands(&mut commands).is_empty());
        assert!(matches!(
            app.notice.as_ref().map(|n| n.kind),
            Some(NoticeKind::Danger)
        ));
        assert!(matches!(
            app.daemon,
            Some(crate::bridge::DaemonState::Down(_))
        ));
    }

    #[test]
    fn settings_exit_class_blocked_while_location_apply_in_flight() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Any;
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        let _ = drain_commands(&mut commands);
        let apply_id = app.locations_ui.pending_apply.as_ref().unwrap().current_id;

        app.select_exit_class(ExitClass::Datacenter);
        assert!(
            drain_commands(&mut commands).is_empty(),
            "no class command may be sent during a location apply"
        );
        assert!(app.locations_ui.pending_class.is_none());
        assert_eq!(app.exit_class_pref, ExitClass::Any);
        assert_eq!(
            app.locations_ui.pending_apply.as_ref().unwrap().current_id,
            apply_id
        );
        assert_eq!(
            app.notice.as_ref().map(|n| n.text.as_str()),
            Some("Wait for the location change to finish.")
        );
    }

    #[test]
    fn overlapping_exit_class_changes_are_ignored_and_first_failure_rolls_back() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.exit_class_pref = ExitClass::Residential;
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);

        app.select_exit_class(ExitClass::Datacenter);
        let first = commands.try_recv().expect("SetExitClass queued");
        assert!(matches!(
            first.command,
            Command::SetExitClass(ExitClass::Datacenter)
        ));
        let first_id = app.locations_ui.pending_class.as_ref().unwrap().id;
        assert_eq!(first_id, first.id);

        // Second rapid change while the first is pending is ignored.
        app.select_exit_class(ExitClass::Residential);
        assert!(drain_commands(&mut commands).is_empty());
        assert_eq!(
            app.locations_ui.pending_class.as_ref().unwrap().id,
            first_id
        );
        assert_eq!(app.exit_class_pref, ExitClass::Datacenter);
        assert!(app.config.as_ref().unwrap().datacenter_exit);
        assert!(!app.config.as_ref().unwrap().residential_exit);

        // A location apply is also blocked while the class change is pending.
        let notice_before = app.notice.clone();
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        assert!(drain_commands(&mut commands).is_empty());
        assert!(app.locations_ui.pending_apply.is_none());
        assert_eq!(
            app.locations_ui.pending_class.as_ref().unwrap().id,
            first_id
        );
        assert_ne!(
            app.notice.as_ref().map(|n| &n.text),
            notice_before.as_ref().map(|n| &n.text)
        );

        // The first failure rolls back exactly the first optimistic change.
        assert!(handle_command_result(
            &mut app,
            first_id,
            "Set exit class",
            &Err("boom".to_owned())
        ));
        assert!(app.locations_ui.pending_class.is_none());
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
        assert!(!app.config.as_ref().unwrap().residential_exit);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
    }

    #[test]
    fn exit_class_is_browse_only_for_pinned_or_random_exit() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        // Default config exit is Auto: daemon flags are updated.
        set_exit_class(&mut app, ExitClass::Residential);
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
        assert!(app.config.as_ref().unwrap().residential_exit);
        let queued = drain_commands(&mut commands);
        assert!(matches!(
            queued[0],
            Command::SetExitClass(ExitClass::Residential)
        ));
        let class_id = app.locations_ui.pending_class.as_ref().unwrap().id;
        assert!(handle_command_result(
            &mut app,
            class_id,
            "Set exit class",
            &Err("nope".to_owned())
        ));
        assert_eq!(app.exit_class_pref, ExitClass::Any);
        assert!(!app.config.as_ref().unwrap().residential_exit);

        // Random exit: preference changes locally, no command is sent.
        app.config.as_mut().unwrap().exit_point = ExitPoint::Random;
        drain_commands(&mut commands);
        set_exit_class(&mut app, ExitClass::Datacenter);
        assert_eq!(app.exit_class_pref, ExitClass::Datacenter);
        assert!(!app.config.as_ref().unwrap().datacenter_exit);
        assert!(drain_commands(&mut commands).is_empty());

        // Pinned gateway exit: also browse-only.
        let valid = "11111111111111111111111111111111";
        app.config.as_mut().unwrap().exit_point = ExitPoint::Gateway {
            identity: nym_vpn_lib_types::NodeIdentity::from_base58_string(valid).unwrap(),
        };
        set_exit_class(&mut app, ExitClass::Residential);
        assert_eq!(app.exit_class_pref, ExitClass::Residential);
        assert!(drain_commands(&mut commands).is_empty());
    }

    #[test]
    fn bridge_reset_restores_pending_apply_config_and_keeps_draft() {
        let (mut app, _commands, _events) = test_app(VpnServiceConfig::default());
        let draft = DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        };
        app.locations_ui.draft = Some(draft.clone());
        apply_location(
            &mut app,
            Hop::Exit,
            LocationNode::Country { code: "DE".into() },
            None,
        );
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Country { .. }
        ));
        app.mark_bridge_down("gone");
        assert!(app.locations_ui.pending_apply.is_none());
        assert!(!app.locations_ui.applying);
        assert!(matches!(
            app.config.as_ref().unwrap().exit_point,
            ExitPoint::Auto { .. }
        ));
        assert_eq!(app.locations_ui.draft, Some(draft));
    }

    #[test]
    fn region_apply_rejects_empty_filtered_group_without_sending() {
        let (mut app, mut commands, _events) = test_app(VpnServiceConfig::default());
        app.gateways.insert(
            GatewayType::Wg,
            vec![gateway_with("gw1", "DE", "Hesse", "Frankfurt")],
        );
        let region = RegionDraft {
            country_code: "DE".into(),
            name: "Saxony".into(),
            native: false,
        };
        let draft = DraftState {
            hop: Hop::Exit,
            base_key: "auto:1:1".into(),
            node: LocationNode::Region {
                name: "Saxony".into(),
            },
            region: Some(region),
        };
        let groups = vec![CountryGroup {
            code: "DE".into(),
            name: "Germany".into(),
            all: vec![0],
            filtered: vec![0],
            point: None,
            counts: ClassCounts::default(),
        }];
        let action = apply_action_for(
            &draft,
            &groups,
            app.gateways_for(GatewayType::Wg),
            Hop::Exit,
        );
        match action {
            Action::Warn(text) => assert!(text.contains("Saxony")),
            _ => panic!("expected warn action for empty region"),
        }
        assert!(drain_commands(&mut commands).is_empty());
        assert!(!app.locations_ui.applying);
    }

    #[allow(clippy::too_many_arguments)]
    fn run_list_frame(
        ctx: &egui::Context,
        screen: Rect,
        events: Vec<egui::Event>,
        world: &World,
        mesh: &mut egui::Mesh,
        current: &LocationNode,
        draft: &DraftState,
        apply_data: &ApplyBarOwned,
        groups: &[CountryGroup],
        available_codes: &HashSet<String>,
        ui_state: &mut LocationsUi,
        actions: &mut Vec<Action>,
        clear_filters: &mut bool,
    ) -> (Pos2, Pos2) {
        let mut centers = (Pos2::ZERO, Pos2::ZERO);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let avail = ui.available_rect_before_wrap();
                    let height = avail.height().max(320.0);
                    let content = Rect::from_min_size(avail.min, vec2(avail.width(), height));
                    let apply_h = 54.0;
                    let gap = 12.0;
                    let list_h = (content.height() - apply_h - gap).max(0.0);
                    let list_rect = Rect::from_min_size(content.min, vec2(content.width(), list_h));
                    let apply_rect = Rect::from_min_size(
                        pos2(content.left(), list_rect.bottom() + gap),
                        vec2(content.width(), apply_h),
                    );
                    let mut screen_ctx = ScreenCtx {
                        world,
                        mesh,
                        flags: None,
                        hop: Hop::Exit,
                        is_exit: true,
                        mixnet: false,
                        gateways: &[],
                        groups,
                        available_codes,
                        active_key: Some("auto:0:0"),
                        active_region_key: None,
                        shown_key: Some("country:de"),
                        selected_code: Some("DE"),
                        current_code: None,
                        selected_auto: false,
                        selected_random: false,
                        pref: ExitClass::Any,
                        filter_active: false,
                        loading_block: false,
                        show_empty: true,
                        list_present: true,
                        current_node: Some(current),
                        active_draft: Some(draft),
                        apply_data: Some(apply_data),
                        reconnect: false,
                        now: 0.0,
                    };
                    show_list_view(ui, ui_state, &mut screen_ctx, actions, clear_filters);

                    let painter = ui.painter();
                    let font = theme::font(12.5);
                    let apply_w =
                        widgets::text_width(painter, "Apply & reconnect", font.clone()) + 26.0;
                    let cancel_w = widgets::text_width(painter, "Cancel", font) + 26.0;
                    let inner = apply_rect.shrink2(vec2(14.0, 10.0));
                    let actions_left = inner.right() - (apply_w + 6.0 + cancel_w);
                    let apply_center = pos2(inner.right() - apply_w * 0.5, inner.center().y);
                    let cancel_center = pos2(actions_left + cancel_w * 0.5, inner.center().y);
                    centers = (apply_center, cancel_center);
                });
        });
        centers
    }

    #[test]
    fn list_view_empty_state_keeps_apply_bar_actions_available() {
        let ctx = egui::Context::default();
        let world = World::load();
        let mut mesh = egui::Mesh::default();
        let current = LocationNode::Auto {
            exclude_user_country: false,
            exclude_entry_point_country: false,
        };
        let draft = DraftState {
            hop: Hop::Exit,
            base_key: "auto:0:0".into(),
            node: LocationNode::Country { code: "DE".into() },
            region: None,
        };
        let apply_data = ApplyBarOwned {
            title: "Germany".into(),
            detail: "Whole country".into(),
        };
        let groups: Vec<CountryGroup> = Vec::new();
        let available_codes = HashSet::new();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0));
        let mut ui_state = LocationsUi::default();
        ui_state.view_mode = ViewMode::List;
        ui_state.draft = Some(draft.clone());
        let mut actions = Vec::new();
        let mut clear_filters = false;

        // First frame lays out the empty-state list and its Apply bar.
        let (apply_center, cancel_center) = run_list_frame(
            &ctx,
            screen,
            Vec::new(),
            &world,
            &mut mesh,
            &current,
            &draft,
            &apply_data,
            &groups,
            &available_codes,
            &mut ui_state,
            &mut actions,
            &mut clear_filters,
        );
        assert!(cancel_center.x < apply_center.x);

        // Click Cancel: the draft clears even though groups are empty.
        let press = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]
        };
        let release = |pos| {
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }]
        };
        run_list_frame(
            &ctx,
            screen,
            press(cancel_center),
            &world,
            &mut mesh,
            &current,
            &draft,
            &apply_data,
            &groups,
            &available_codes,
            &mut ui_state,
            &mut actions,
            &mut clear_filters,
        );
        run_list_frame(
            &ctx,
            screen,
            release(cancel_center),
            &world,
            &mut mesh,
            &current,
            &draft,
            &apply_data,
            &groups,
            &available_codes,
            &mut ui_state,
            &mut actions,
            &mut clear_filters,
        );
        assert!(
            ui_state.draft.is_none(),
            "Cancel must be reachable with zero groups and a staged draft"
        );

        // Click Apply with the draft restored: the apply action is emitted.
        ui_state.draft = Some(draft.clone());
        run_list_frame(
            &ctx,
            screen,
            press(apply_center),
            &world,
            &mut mesh,
            &current,
            &draft,
            &apply_data,
            &groups,
            &available_codes,
            &mut ui_state,
            &mut actions,
            &mut clear_filters,
        );
        run_list_frame(
            &ctx,
            screen,
            release(apply_center),
            &world,
            &mut mesh,
            &current,
            &draft,
            &apply_data,
            &groups,
            &available_codes,
            &mut ui_state,
            &mut actions,
            &mut clear_filters,
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Apply {
                    hop: Hop::Exit,
                    node: LocationNode::Country { code },
                    region_mark: None,
                } if code == "DE"
            )),
            "Apply must be reachable with zero groups and a staged draft"
        );
    }

    #[test]
    fn derivation_cache_reuses_groups_and_invalidates_on_input_changes() {
        let gws = vec![
            gateway_with("gw1", "DE", "Hesse", "Frankfurt"),
            gateway_with("gw2", "FR", "Ile-de-France", "Paris"),
        ];
        let key =
            |generation: u64, mode: VpnMode, hop: Hop, pref: ExitClass, query: &str| DeriveKey {
                generation,
                mode,
                hop,
                pref,
                query: query.to_owned(),
            };
        let mut cache = DerivedGroups::default();
        {
            let (groups, codes, totals) = cache.update(
                key(1, VpnMode::Wg, Hop::Exit, ExitClass::Any, ""),
                &gws,
                false,
            );
            assert_eq!(groups.len(), 2);
            assert_eq!(codes.len(), 2);
            assert_eq!(totals.unknown, 2);
        }
        assert_eq!(cache.computations(), 1);

        // Same inputs/generation: cached groups are reused.
        {
            let (groups, _, _) = cache.update(
                key(1, VpnMode::Wg, Hop::Exit, ExitClass::Any, ""),
                &gws,
                false,
            );
            assert_eq!(groups.len(), 2);
        }
        assert_eq!(cache.computations(), 1);

        // Query change.
        {
            let (groups, _, _) = cache.update(
                key(1, VpnMode::Wg, Hop::Exit, ExitClass::Any, "frankfurt"),
                &gws,
                false,
            );
            assert_eq!(groups.len(), 1);
        }
        assert_eq!(cache.computations(), 2);

        // Class preference change.
        cache.update(
            key(
                1,
                VpnMode::Wg,
                Hop::Exit,
                ExitClass::Residential,
                "frankfurt",
            ),
            &gws,
            false,
        );
        assert_eq!(cache.computations(), 3);
        assert!(cache.groups.is_empty());

        // Hop change.
        cache.update(
            key(1, VpnMode::Wg, Hop::Entry, ExitClass::Any, "frankfurt"),
            &gws,
            false,
        );
        assert_eq!(cache.computations(), 4);

        // Mode change.
        cache.update(
            key(1, VpnMode::Mixnet, Hop::Entry, ExitClass::Any, "frankfurt"),
            &gws,
            true,
        );
        assert_eq!(cache.computations(), 5);

        // Gateway list generation change.
        cache.update(
            key(2, VpnMode::Mixnet, Hop::Entry, ExitClass::Any, "frankfurt"),
            &gws,
            true,
        );
        assert_eq!(cache.computations(), 6);
    }

    #[test]
    fn gateway_list_result_bumps_generation_and_refreshes_groups() {
        let (mut app, mut commands, events) = test_app(VpnServiceConfig::default());
        let gw_type = GatewayType::Wg;
        app.gateways.insert(
            gw_type,
            vec![gateway_with("gw1", "DE", "Hesse", "Frankfurt")],
        );
        let mut derived = DerivedGroups::default();
        let initial_gateways = app.gateways_for(gw_type).to_vec();
        app.locations_ui.prepare_derived(
            &mut derived,
            &initial_gateways,
            VpnMode::Wg,
            Hop::Exit,
            ExitClass::Any,
            String::new(),
        );
        {
            let (groups, codes, _) = derived.current();
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].code, "DE");
            assert!(codes.contains("DE"));
        }
        assert_eq!(derived.computations(), 1);

        // Replace the app gateway list through the real command-result path.
        app.gateways.remove(&gw_type);
        app.ensure_gateways_for_mode(VpnMode::Wg);
        let request = commands.try_recv().expect("ListGateways(Wg) queued");
        let generation_before = app.locations_ui.gateway_generation;
        events
            .send(BridgeEvent::CommandResult {
                id: request.id,
                command: "Load gateways",
                result: Ok(CommandOutput::Gateways {
                    gw_type,
                    gateways: vec![gateway_with("gw2", "FR", "Ile-de-France", "Paris")],
                }),
            })
            .unwrap();
        app.pump_bridge();
        assert!(
            app.locations_ui.gateway_generation > generation_before,
            "Ok Gateways result must bump the derivation generation"
        );
        assert_eq!(app.gateways_for(gw_type).len(), 1);
        assert_eq!(app.gateways_for(gw_type)[0].identity_key, "gw2");

        // The production derivation seam must see the new generation/list.
        let new_gateways = app.gateways_for(gw_type).to_vec();
        app.locations_ui.prepare_derived(
            &mut derived,
            &new_gateways,
            VpnMode::Wg,
            Hop::Exit,
            ExitClass::Any,
            String::new(),
        );
        let (groups, codes, _) = derived.current();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].code, "FR");
        assert!(codes.contains("FR"));
        assert!(!codes.contains("DE"));
        assert_eq!(derived.computations(), 2);
    }

    #[test]
    fn search_auto_open_prefers_country_match_then_first_group() {
        let group = |code: &str, name: &str| CountryGroup {
            code: code.to_owned(),
            name: name.to_owned(),
            all: Vec::new(),
            filtered: Vec::new(),
            point: None,
            counts: ClassCounts::default(),
        };
        let groups = vec![
            group("DE", "Germany"),
            group("LT", "Lithuania"),
            group("US", "United States of America"),
        ];
        // Country-name match wins even when it is not the first group.
        assert_eq!(best_search_code(&groups, "lithuania"), Some("LT"));
        // Code match works too.
        assert_eq!(best_search_code(&groups, "us"), Some("US"));
        // Gateway/city-only match (no country match): first group opens.
        assert_eq!(best_search_code(&groups, "berlin"), Some("DE"));
        // Empty query / no groups: nothing opens.
        assert_eq!(best_search_code(&groups, ""), None);
        assert_eq!(best_search_code(&[], "de"), None);
    }
}
