//! Background bridge to `nym-vpnd` over its named-pipe gRPC interface.
//!
//! A dedicated thread runs a single-threaded Tokio runtime that owns the
//! daemon connection: it connects to `\\.\pipe\nym-vpn` via
//! `nym_vpn_proto::rpc_client::RpcClient`, retries every couple of seconds
//! while the service is unavailable, fetches a snapshot (`get_info`,
//! `get_config`, `get_tunnel_state`, `get_account_state`) and then follows the
//! `ListenToEvents` stream. Everything is forwarded to the UI as
//! [`BridgeEvent`]s over a std channel; each send wakes egui with
//! `Context::request_repaint`, so an idle daemon means zero UI wake-ups.
//!
//! Phase 2 adds the reverse path: the UI sends [`Command`]s over a Tokio
//! unbounded channel; the bridge thread executes them against the same
//! `RpcClient` and reports each outcome on the event channel as
//! [`BridgeEvent::CommandResult`]. No RPC ever runs on the UI thread. While
//! the daemon is unreachable, queued commands are answered with a
//! "service offline" error and the reconnect/Retry loop keeps running.
//!
//! This mirrors the legacy Tauri backend's `vpnd` spy loop
//! (`nym-vpn-app/src-tauri/src/main.rs`, `vpnd/client.rs`).

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use nym_vpn_lib_types::{
    AccountCommandError, AccountControllerState, BridgeMode, BridgeTransport, DnsServer,
    EntryPoint, ExitPoint, FrontingMode, Gateway, GatewayType, GetRecentGatewaysParams,
    HttpRpcSettings, ListGatewaysOptions, MixnetTrafficConfig, ParsedAccountLinks, RecentGateways,
    Socks5Settings, Socks5Status, SplitApp, TunnelEvent, TunnelState, TunnelType,
    VpnAccountSummary, VpnServiceConfig, VpnServiceInfo, ZeroizingStoreAccountRequest,
};
use nym_vpn_proto::rpc_client::{Error as RpcError, RpcClient};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_stream::{Stream, StreamExt};
use zeroize::Zeroize;

/// Zeroize-on-drop wrapper for the recovery phrase.
///
/// The phrase is only ever moved from the onboarding input buffer into this
/// wrapper and then into `Command::AddAccount`. `Debug` is redacted so the
/// secret cannot leak through logs or error formatting, and `Drop` calls
/// `Zeroize::zeroize` on the backing `String`.
pub struct SecretMnemonic(String);

impl SecretMnemonic {
    pub fn new(phrase: String) -> Self {
        Self(phrase)
    }

    /// Moves the phrase out for the daemon RPC request. The now-empty wrapper
    /// is still zeroized on drop.
    pub fn into_inner(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl fmt::Debug for SecretMnemonic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretMnemonic([redacted])")
    }
}

impl Drop for SecretMnemonic {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Delay between daemon connection attempts and after an event stream ends.
/// Matches `VPND_RETRY_INTERVAL` in the legacy backend.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// Per-RPC timeout for snapshot/command calls. Expiry tears the session down
/// so the supervisor reconnects instead of wedging the bridge loop.
const RPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Fixed error code for any non-account-detail failure from `store_account`.
/// Raw RPC/transport errors are never forwarded because they may echo request
/// contents into traces, events or notices.
pub const ACCOUNT_RPC_FAILED_CODE: &str = "account-rpc-failed";

/// Fixed error code emitted when an RPC exceeds the per-request timeout.
pub const REQUEST_TIMEOUT_CODE: &str = "Request timed out";

/// Closed set of account-import error codes that may cross the bridge.
///
/// `SessionClient::store_account` only emits `account_error_code` values or
/// `ACCOUNT_RPC_FAILED_CODE`; timeouts are emitted separately. Everything else
/// is remapped to `ACCOUNT_RPC_FAILED_CODE` so raw daemon/transport strings
/// (which may echo phrase material) never reach traces, events or the UI.
const ACCOUNT_PASSTHROUGH_ERROR_CODES: &[&str] = &[
    "account-invalid-mnemonic",
    "account-invalid-secret",
    "existing-account",
    "no-account-stored",
    "no-device-stored",
    "insufficient-funds",
    "offline",
    "rate-limited",
    "account-error",
    ACCOUNT_RPC_FAILED_CODE,
    REQUEST_TIMEOUT_CODE,
];

/// Passes through known fixed account error codes and remaps everything else
/// to the fixed non-secret `ACCOUNT_RPC_FAILED_CODE`.
pub fn sanitize_account_error_code(err: &str) -> &'static str {
    ACCOUNT_PASSTHROUGH_ERROR_CODES
        .iter()
        .copied()
        .find(|code| *code == err)
        .unwrap_or(ACCOUNT_RPC_FAILED_CODE)
}

/// SemVer requirement baked in from `vpnd_compat.toml` by `build.rs`.
const VPND_COMPAT_REQ: Option<&str> = option_env!("VPND_COMPAT_REQ");

/// The daemon identity shown in the status tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonInfo {
    pub version: String,
    pub network: String,
    pub git_commit: String,
}

impl From<VpnServiceInfo> for DaemonInfo {
    fn from(info: VpnServiceInfo) -> Self {
        Self {
            version: info.version,
            network: info.nym_network.network_name,
            git_commit: info.git_commit,
        }
    }
}

/// Reachability and compatibility of `nym-vpnd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonState {
    /// The pipe refused the connection (authentication denied).
    AuthDenied,
    /// Reachable, but older than the client's requirement.
    NonCompat {
        info: DaemonInfo,
        requirement: String,
    },
    /// Reachable and compatible.
    Ok(DaemonInfo),
    /// Not reachable; the payload is the last transport/RPC error.
    Down(String),
}

/// Exit gateway class preference used by auto-selected exits. Mirrors the
/// legacy `ExitNodeClass` (`any` / `residential` / `datacenter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExitClass {
    #[default]
    Any,
    Residential,
    Datacenter,
}

impl ExitClass {
    pub fn is_any(self) -> bool {
        self == Self::Any
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Residential => "Residential",
            Self::Datacenter => "Datacenter",
        }
    }
}

/// Request id returned by [`Bridge::send`] and echoed on the matching
/// [`BridgeEvent::CommandResult`].
pub type RequestId = u64;

/// UI -> daemon operations. Everything here runs on the bridge thread against
/// the daemon's `RpcClient`.
#[derive(Debug)]
pub enum Command {
    Connect,
    Disconnect,
    ReconnectTunnel,
    SetMode(nym_vpn_lib_types::TunnelType),
    SetEntryPoint(EntryPoint),
    SetExitPoint(ExitPoint),
    SetExitClass(ExitClass),
    SetAllowLan(bool),
    SetDisableIpv6(bool),
    SetEnableAdBlocking(bool),
    SetEnableConflictDetection(bool),
    SetBridgeMode(BridgeMode),
    SetLockdownMode(bool),
    SetAutoConnect(bool),
    SetEnableTwoHop(bool),
    SetNetstack(bool),
    SetEnableCustomDns(bool),
    SetCustomDns(Vec<DnsServer>),
    SetMixnetTraffic(MixnetTrafficConfig),
    SetFrontingMode(FrontingMode),
    SetTransportPreference(Option<BridgeTransport>),
    SetEnableGeoLocation(bool),
    SetGatewayIndependence(bool),
    SetGatewayIndependenceNotifications(bool),
    NetworkStatsSetEnabled(bool),
    NetworkStatsAllowDisconnected(bool),
    NetworkStatsResetSeed,
    SetEnableQuad9(bool),
    EnableSocks5(Socks5Settings, HttpRpcSettings, ExitPoint),
    DisableSocks5,
    GetSocks5Status,
    SplitTunnelSetEnabled(bool),
    SplitTunnelAddApp(String),
    SplitTunnelRemoveApp(String),
    SplitTunnelClear,
    SplitTunnelSupported,
    GeoExclusionSetEnabled(bool),
    GeoExclusionSetListenPort(u16),
    GeoExclusionSetCountries(Vec<String>),
    ListGateways(GatewayType),
    GetRecentGateways(TunnelType),
    RefreshAccount,
    AddAccount(SecretMnemonic),
    ForgetAccount,
    GetAccountState,
    GetAccountId,
    GetAccountSummary,
    GetAccountLinks,
}

impl Command {
    /// Short human-readable verb used in error messages and notices.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connect => "Connect",
            Self::Disconnect => "Disconnect",
            Self::ReconnectTunnel => "Reconnect",
            Self::SetMode(_) => "Change mode",
            Self::SetEntryPoint(_) => "Set entry",
            Self::SetExitPoint(_) => "Set exit",
            Self::SetExitClass(_) => "Set exit class",
            Self::SetAllowLan(_) => "Set LAN access",
            Self::SetDisableIpv6(_) => "Set IPv6",
            Self::SetEnableAdBlocking(_) => "Set ad blocking",
            Self::SetEnableConflictDetection(_) => "Set conflict detection",
            Self::SetBridgeMode(_) => "Set bridge mode",
            Self::SetLockdownMode(_) => "Set lockdown",
            Self::SetAutoConnect(_) => "Set auto-connect",
            Self::SetEnableTwoHop(_) => "Set two-hop",
            Self::SetNetstack(_) => "Set netstack",
            Self::SetEnableCustomDns(_) => "Set custom DNS",
            Self::SetCustomDns(_) => "Set DNS servers",
            Self::SetMixnetTraffic(_) => "Set mixnet tuning",
            Self::SetFrontingMode(_) => "Set fronting",
            Self::SetTransportPreference(_) => "Set bridge transport",
            Self::SetEnableGeoLocation(_) => "Set gateway geo-location",
            Self::SetGatewayIndependence(_) => "Set gateway independence",
            Self::SetGatewayIndependenceNotifications(_) => {
                "Set gateway independence notifications"
            }
            Self::NetworkStatsSetEnabled(_) => "Set network statistics",
            Self::NetworkStatsAllowDisconnected(_) => "Set statistics when disconnected",
            Self::NetworkStatsResetSeed => "Reset statistics identity",
            Self::SetEnableQuad9(_) => "Set Quad9 DNS",
            Self::EnableSocks5(..) => "Enable SOCKS5 proxy",
            Self::DisableSocks5 => "Disable SOCKS5 proxy",
            Self::GetSocks5Status => "Load SOCKS5 status",
            Self::SplitTunnelSetEnabled(_) => "Set split tunneling",
            Self::SplitTunnelAddApp(_) => "Add split tunnel app",
            Self::SplitTunnelRemoveApp(_) => "Remove split tunnel app",
            Self::SplitTunnelClear => "Clear split tunnel apps",
            Self::SplitTunnelSupported => "Check split tunnel support",
            Self::GeoExclusionSetEnabled(_) => "Set geo exclusion",
            Self::GeoExclusionSetListenPort(_) => "Set geo exclusion port",
            Self::GeoExclusionSetCountries(_) => "Set geo exclusion countries",
            Self::ListGateways(_) => "Load gateways",
            Self::GetRecentGateways(_) => "Load recent gateways",
            Self::RefreshAccount => "Refresh account",
            Self::AddAccount(_) => "Add account",
            Self::ForgetAccount => "Forget device",
            Self::GetAccountState => "Load account state",
            Self::GetAccountId => "Load account ID",
            Self::GetAccountSummary => "Load account summary",
            Self::GetAccountLinks => "Load account links",
        }
    }

    /// True for the Wave 5 settings commands whose daemon/transport errors are
    /// remapped to fixed friendly codes before they cross the bridge (raw
    /// validation strings must not reach traces, events or notices).
    pub(crate) fn uses_fixed_error_codes(&self) -> bool {
        matches!(
            self,
            Self::SetEnableTwoHop(_)
                | Self::SetNetstack(_)
                | Self::SetEnableCustomDns(_)
                | Self::SetCustomDns(_)
                | Self::SetMixnetTraffic(_)
                | Self::SetFrontingMode(_)
                | Self::SetTransportPreference(_)
                | Self::SetEnableGeoLocation(_)
                | Self::SetGatewayIndependence(_)
                | Self::SetGatewayIndependenceNotifications(_)
                | Self::NetworkStatsSetEnabled(_)
                | Self::NetworkStatsAllowDisconnected(_)
                | Self::NetworkStatsResetSeed
                | Self::SetEnableQuad9(_)
                | Self::EnableSocks5(..)
                | Self::DisableSocks5
                | Self::GetSocks5Status
                | Self::SplitTunnelSetEnabled(_)
                | Self::SplitTunnelAddApp(_)
                | Self::SplitTunnelRemoveApp(_)
                | Self::SplitTunnelClear
                | Self::SplitTunnelSupported
                | Self::GeoExclusionSetEnabled(_)
                | Self::GeoExclusionSetListenPort(_)
                | Self::GeoExclusionSetCountries(_)
        )
    }
}

/// Successful command payloads.
#[derive(Debug)]
pub enum CommandOutput {
    Unit,
    Bool(bool),
    Gateways {
        gw_type: GatewayType,
        gateways: Vec<Gateway>,
    },
    RecentGateways {
        tunnel_type: TunnelType,
        recent: RecentGateways,
    },
    AccountState(AccountControllerState),
    AccountId(Option<String>),
    AccountSummary(Option<VpnAccountSummary>),
    AccountLinks(ParsedAccountLinks),
    Socks5Status(Socks5Status),
}

/// What the bridge thread sends to the UI thread.
#[derive(Debug)]
pub enum BridgeEvent {
    Daemon(DaemonState),
    Config(Box<VpnServiceConfig>),
    TunnelState(TunnelState),
    AccountState(AccountControllerState),
    CommandResult {
        id: RequestId,
        command: &'static str,
        result: Result<CommandOutput, String>,
    },
}

pub(crate) struct Outgoing {
    pub(crate) id: RequestId,
    pub(crate) command: Command,
}

/// Handle to the bridge thread.
pub struct Bridge {
    rx: Receiver<BridgeEvent>,
    cmd_tx: UnboundedSender<Outgoing>,
    retry: Arc<Notify>,
    next_id: AtomicU64,
}

impl Bridge {
    /// Starts the bridge thread; events are drained from the returned handle
    /// on the UI thread. `trace` prints bridge activity to stdout.
    pub fn spawn(ctx: egui::Context, trace: bool) -> Self {
        Self::spawn_with(ctx, trace, |job| {
            std::thread::Builder::new()
                .name("nym-vpnd-bridge".to_owned())
                .spawn(job)
                .map(|_handle| ())
        })
    }

    /// Testable spawn seam: `launcher` runs the bridge job on a thread. If it
    /// fails, or the thread exits unexpectedly later, the UI receives a
    /// `DaemonState::Down` event so the status stops pulsing and Retry works.
    fn spawn_with(
        ctx: egui::Context,
        trace: bool,
        launcher: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let retry = Arc::new(Notify::new());
        let wake_retry = Arc::clone(&retry);
        let tx_failure = tx.clone();
        let ctx_failure = ctx.clone();

        let job: Box<dyn FnOnce() + Send> = Box::new(move || {
            let mut exit_guard = BridgeExitGuard {
                tx: tx.clone(),
                ctx: ctx.clone(),
                reason: Some("The VPN service bridge stopped.".to_owned()),
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(supervise(ctx, tx, cmd_rx, wake_retry, trace)),
                Err(err) => {
                    eprintln!("[bridge] failed to start Tokio runtime: {err}");
                    exit_guard.reason = Some(format!("failed to start bridge runtime: {err}"));
                }
            }
            drop(exit_guard);
        });

        if let Err(err) = launcher(job) {
            eprintln!("[bridge] failed to spawn bridge thread: {err}");
            let _ = tx_failure.send(BridgeEvent::Daemon(DaemonState::Down(format!(
                "failed to start bridge thread: {err}"
            ))));
            ctx_failure.request_repaint();
        }

        Self {
            rx,
            cmd_tx,
            retry,
            next_id: AtomicU64::new(1),
        }
    }

    /// Everything the daemon has reported since the previous frame.
    pub fn events(&self) -> impl Iterator<Item = BridgeEvent> + '_ {
        self.rx.try_iter()
    }

    /// Drains all queued bridge events and reports whether the bridge event
    /// channel has been closed (bridge thread exited) after the queue.
    pub fn drain_events(&self) -> (Vec<BridgeEvent>, bool) {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(event) => events.push(event),
                Err(mpsc::TryRecvError::Empty) => return (events, false),
                Err(mpsc::TryRecvError::Disconnected) => return (events, true),
            }
        }
    }

    /// True while the bridge thread still owns the command receiver.
    pub fn is_alive(&self) -> bool {
        !self.cmd_tx.is_closed()
    }

    /// Queues a command for the bridge thread. Returns its request id, or
    /// `None` when the bridge thread is gone.
    pub fn send(&self, command: Command) -> Option<RequestId> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.cmd_tx.send(Outgoing { id, command }).ok().map(|()| id)
    }

    /// Reconnect immediately instead of waiting out the retry delay.
    pub fn retry(&self) {
        self.retry.notify_one();
    }
}

/// Ensures the UI learns when the bridge thread exits unexpectedly (panic,
/// runtime failure, or an early return while the UI is still alive).
struct BridgeExitGuard {
    tx: Sender<BridgeEvent>,
    ctx: egui::Context,
    reason: Option<String>,
}

impl Drop for BridgeExitGuard {
    fn drop(&mut self) {
        let Some(reason) = self.reason.take() else {
            return;
        };
        if self
            .tx
            .send(BridgeEvent::Daemon(DaemonState::Down(reason)))
            .is_ok()
        {
            self.ctx.request_repaint();
        }
    }
}

/// Sends events to the UI and wakes it up to render them.
struct Emitter {
    tx: Sender<BridgeEvent>,
    ctx: egui::Context,
    trace: bool,
    #[cfg(test)]
    trace_log: Option<Arc<std::sync::Mutex<Vec<String>>>>,
}

impl Emitter {
    /// Returns `false` once the UI is gone and the bridge should stop.
    fn send(&self, event: BridgeEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        self.ctx.request_repaint();
        true
    }

    fn trace(&self, args: std::fmt::Arguments<'_>) {
        #[cfg(test)]
        if let Some(log) = &self.trace_log {
            log.lock().unwrap().push(args.to_string());
        }
        if self.trace {
            println!("[bridge] {args}");
        }
    }
}

/// Outcome of attempting to open a fresh daemon connection.
enum ConnectOutcome {
    Connected(RpcClient),
    /// Retry after backoff. The payload is true when the pipe was simply
    /// unreachable (`Down`), i.e. the service is likely stopped — as opposed
    /// to `AuthDenied`, where the service is up but refused this client.
    Retry(bool),
    Shutdown,
}

/// Windows service name for the daemon started on launch when inactive.
pub const DAEMON_SERVICE_NAME: &str = "nym-vpnd";

/// Env kill-switch for launch-time daemon auto-start (tests/automation).
pub const NO_DAEMON_AUTOSTART_ENV: &str = "NYMLITE_NO_DAEMON_AUTOSTART";

fn daemon_autostart_disabled() -> bool {
    std::env::var(NO_DAEMON_AUTOSTART_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Launch-time auto-start decision: only when the pipe was unreachable, the
/// daemon has never been reached in this process (launch, not a mid-session
/// drop), it has not already been tried once, the kill-switch is off, and
/// autostart is not suppressed (binary missing or a recent attempt).
fn should_autostart_daemon(
    ever_connected: bool,
    already_tried: bool,
    pipe_unreachable: bool,
    disabled: bool,
    suppressed: bool,
) -> bool {
    pipe_unreachable && !ever_connected && !already_tried && !disabled && !suppressed
}

/// How long after an autostart attempt a relaunch must not prompt again.
const AUTOSTART_SUPPRESS_SECS: u64 = 600;

/// Pure suppression decision: never prompt when the service binary is
/// missing (sc start can only fail — the setup/repair card is the fix),
/// and not within the window after a previous attempt.
fn autostart_suppressed(binary_exists: bool, last_attempt_age_secs: Option<u64>) -> bool {
    if !binary_exists {
        return true;
    }
    last_attempt_age_secs.is_some_and(|age| age < AUTOSTART_SUPPRESS_SECS)
}

fn autostart_stamp_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|d| d.join("NymLite").join("daemon-autostart.stamp"))
}

/// Seconds since the persisted last autostart attempt, if any.
fn last_autostart_age_secs() -> Option<u64> {
    let text = std::fs::read_to_string(autostart_stamp_path()?).ok()?;
    let then: u64 = text.split_whitespace().next()?.parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(now.saturating_sub(then))
}

fn record_autostart_attempt(running: bool) {
    if let Some(path) = autostart_stamp_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            let _ = std::fs::write(
                &path,
                format!(
                    "{} {}\n",
                    now.as_secs(),
                    if running { "running" } else { "failed" }
                ),
            );
        }
    }
}

/// Hidden elevated autostart command for `sc start`: a plain-token
/// PowerShell invocation (no quoted arguments) launched via
/// `ShellExecuteW("runas", SW_HIDE)` directly from this process — no
/// launcher file in `%TEMP%` for a same-user process to swap before
/// the UAC run. The service is never stopped or restarted here —
/// this path is only reached when the pipe refused to connect and
/// the binary is present.
#[cfg(windows)]
fn daemon_start_args() -> String {
    format!(
        "-NoProfile -NonInteractive -WindowStyle Hidden -Command sc.exe start {DAEMON_SERVICE_NAME}"
    )
}

#[cfg(windows)]
fn start_daemon_service() -> Result<bool, String> {
    crate::shell::daemon_install::shell_execute_runas("powershell.exe", &daemon_start_args())
        .map_err(|e| format!("could not launch the elevation helper: {e}"))?;
    // ShellExecute gives us no handle: poll for RUNNING (a cancelled
    // UAC simply never reaches it and the poll times out).
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if crate::shell::daemon_install::daemon_service_running() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(crate::shell::daemon_install::daemon_service_running())
}

#[cfg(not(windows))]
fn start_daemon_service() -> Result<bool, String> {
    Err("daemon auto-start is Windows-only".to_owned())
}

/// Attempts the one-shot elevated service start on a blocking thread (the
/// UAC wait must not stall the bridge runtime), traces the outcome, and
/// persists a stamp so a relaunch does not prompt again immediately.
async fn autostart_daemon_once(emit: &Emitter) {
    emit.trace(format_args!(
        "daemon unreachable at launch; attempting elevated start of {DAEMON_SERVICE_NAME}"
    ));
    match tokio::task::spawn_blocking(start_daemon_service).await {
        Ok(Ok(running)) => {
            record_autostart_attempt(running);
            emit.trace(format_args!(
                "elevated {DAEMON_SERVICE_NAME} start finished: running={running}"
            ));
        }
        Ok(Err(err)) => {
            record_autostart_attempt(false);
            emit.trace(format_args!(
                "elevated {DAEMON_SERVICE_NAME} start failed: {err}"
            ));
        }
        Err(err) => {
            record_autostart_attempt(false);
            emit.trace(format_args!(
                "elevated {DAEMON_SERVICE_NAME} start task failed: {err}"
            ));
        }
    }
}

/// Outcome of one daemon session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionEnd {
    /// The UI is gone (event receiver closed); the bridge thread should exit.
    Shutdown,
    /// The session failed or the daemon went away; supervise waits and retries.
    Reconnect,
}

async fn connect_client(emit: &Emitter) -> ConnectOutcome {
    // Bound the pipe connect with the same timeout as other RPCs: an
    // unbounded `RpcClient::new()` can wedge the supervisor forever
    // on a stuck pipe, with no retry and no autostart.
    let outcome = tokio::time::timeout(RPC_TIMEOUT, RpcClient::new()).await;
    match outcome {
        Ok(Ok(client)) => {
            emit.trace(format_args!("connected to the daemon pipe"));
            ConnectOutcome::Connected(client)
        }
        Ok(Err(RpcError::AuthenticationRequired)) => {
            emit.trace(format_args!("pipe refused the connection"));
            if emit.send(BridgeEvent::Daemon(DaemonState::AuthDenied)) {
                ConnectOutcome::Retry(false)
            } else {
                ConnectOutcome::Shutdown
            }
        }
        Err(_) => {
            emit.trace(format_args!("connect timed out after {RPC_TIMEOUT:?}"));
            if emit.send(BridgeEvent::Daemon(DaemonState::Down(
                REQUEST_TIMEOUT_CODE.to_owned(),
            ))) {
                ConnectOutcome::Retry(true)
            } else {
                ConnectOutcome::Shutdown
            }
        }
        Ok(Err(err)) => {
            emit.trace(format_args!("connect failed: {err}"));
            if emit.send(BridgeEvent::Daemon(DaemonState::Down(err.to_string()))) {
                ConnectOutcome::Retry(true)
            } else {
                ConnectOutcome::Shutdown
            }
        }
    }
}

async fn supervise(
    ctx: egui::Context,
    tx: Sender<BridgeEvent>,
    mut commands: UnboundedReceiver<Outgoing>,
    retry: Arc<Notify>,
    trace: bool,
) {
    let emit = Emitter {
        tx,
        ctx,
        trace,
        #[cfg(test)]
        trace_log: None,
    };

    // Launch-time daemon auto-start: one elevated attempt, only if the pipe
    // was unreachable before this process ever connected (service inactive
    // at launch). A mid-session drop never re-triggers it, and an active
    // service (connected, or AuthDenied) never prompts.
    let mut ever_connected = false;
    let mut autostart_tried = false;

    loop {
        match connect_client(&emit).await {
            ConnectOutcome::Connected(client) => {
                ever_connected = true;
                match run_session(&emit, &mut commands, client, RPC_TIMEOUT).await {
                    SessionEnd::Shutdown => return,
                    SessionEnd::Reconnect => {}
                }
            }
            ConnectOutcome::Shutdown => return,
            ConnectOutcome::Retry(pipe_unreachable) => {
                let binary_exists = crate::shell::daemon_install::service_binary_exists();
                // Latch: binary missing at launch means this process
                // never autostarts (a repair install started from the
                // setup card starts the service itself; re-checking
                // later would race it and double-prompt).
                if pipe_unreachable && !ever_connected && !binary_exists {
                    autostart_tried = true;
                }
                if should_autostart_daemon(
                    ever_connected,
                    autostart_tried,
                    pipe_unreachable,
                    daemon_autostart_disabled(),
                    autostart_suppressed(binary_exists, last_autostart_age_secs()),
                ) {
                    autostart_tried = true;
                    autostart_daemon_once(&emit).await;
                    // Reconnect right away; if the pipe is not up yet the
                    // normal retry/backoff below takes over (no re-prompt).
                    continue;
                }
            }
        }

        // The session failed or the daemon went away: answer queued commands
        // with an error and wait before reconnecting unless Retry was clicked.
        let wait = tokio::time::sleep(RETRY_INTERVAL);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                () = &mut wait => break,
                _ = retry.notified() => break,
                outgoing = commands.recv() => match outgoing {
                    Some(outgoing) => {
                        emit.trace(format_args!(
                            "command #{} {} rejected: service offline",
                            outgoing.id,
                            outgoing.command.label()
                        ));
                        let command = outgoing.command.label();
                        if !emit.send(BridgeEvent::CommandResult {
                            id: outgoing.id,
                            command,
                            result: Err("Service offline".to_owned()),
                        }) {
                            return;
                        }
                    }
                    None => return,
                }
            }
        }
    }
}

/// The subset of daemon RPCs used by a session, expressed with plain string
/// errors so tests can drive the real session loop with a simulated client.
#[allow(async_fn_in_trait)]
trait SessionClient {
    type Events: Stream<Item = Result<TunnelEvent, String>> + Unpin;

    async fn get_info(&mut self) -> Result<DaemonInfo, String>;
    async fn get_config(&mut self) -> Result<VpnServiceConfig, String>;
    async fn get_tunnel_state(&mut self) -> Result<TunnelState, String>;
    async fn get_account_state(&mut self) -> Result<AccountControllerState, String>;
    async fn listen_to_events(&mut self) -> Result<Self::Events, String>;

    async fn connect_tunnel(&mut self) -> Result<(), String>;
    async fn disconnect_tunnel(&mut self) -> Result<(), String>;
    async fn reconnect_tunnel(&mut self) -> Result<(), String>;
    async fn set_enable_two_hop(&mut self, enable: bool) -> Result<(), String>;
    async fn set_entry_point(&mut self, point: EntryPoint) -> Result<(), String>;
    async fn set_exit_point(&mut self, point: ExitPoint) -> Result<(), String>;
    async fn set_residential_exit(&mut self, enable: bool) -> Result<(), String>;
    async fn set_datacenter_exit(&mut self, enable: bool) -> Result<(), String>;
    async fn set_allow_lan(&mut self, enable: bool) -> Result<(), String>;
    async fn set_disable_ipv6(&mut self, enable: bool) -> Result<(), String>;
    async fn set_enable_ad_blocking(&mut self, enable: bool) -> Result<(), String>;
    async fn set_enable_conflict_detection(&mut self, enable: bool) -> Result<(), String>;
    async fn set_bridge_mode(&mut self, mode: BridgeMode) -> Result<(), String>;
    async fn set_lockdown_mode(&mut self, enable: bool) -> Result<(), String>;
    async fn set_auto_connect(&mut self, enable: bool) -> Result<(), String>;
    async fn set_netstack(&mut self, netstack: bool) -> Result<(), String>;
    async fn set_enable_custom_dns(&mut self, enable: bool) -> Result<(), String>;
    async fn set_custom_dns(&mut self, dns_servers: Vec<DnsServer>) -> Result<(), String>;
    async fn set_mixnet_traffic_config(
        &mut self,
        config: MixnetTrafficConfig,
    ) -> Result<(), String>;
    async fn set_fronting_mode(&mut self, mode: FrontingMode) -> Result<(), String>;
    async fn set_transport_preference(
        &mut self,
        preference: Option<BridgeTransport>,
    ) -> Result<(), String>;
    async fn set_enable_geo_location(&mut self, enable: bool) -> Result<(), String>;
    async fn set_enable_gateway_independence(&mut self, enable: bool) -> Result<(), String>;
    async fn set_gateway_independence_notifications(&mut self, enable: bool) -> Result<(), String>;
    async fn network_stats_set_enabled(&mut self, enabled: bool) -> Result<(), String>;
    async fn network_stats_allow_disconnected(&mut self, allow: bool) -> Result<(), String>;
    async fn network_stats_reset_seed(&mut self) -> Result<(), String>;
    async fn set_enable_quad9(&mut self, enable: bool) -> Result<(), String>;
    async fn enable_socks5(
        &mut self,
        socks5_settings: Socks5Settings,
        http_rpc_settings: HttpRpcSettings,
        exit_point: ExitPoint,
    ) -> Result<(), String>;
    async fn disable_socks5(&mut self) -> Result<(), String>;
    async fn get_socks5_status(&mut self) -> Result<Socks5Status, String>;
    async fn is_split_tunnel_supported(&mut self) -> Result<bool, String>;
    async fn set_enable_split_tunnel(&mut self, enable: bool) -> Result<(), String>;
    async fn add_split_tunnel_app(&mut self, app: SplitApp) -> Result<(), String>;
    async fn remove_split_tunnel_app(&mut self, app: SplitApp) -> Result<(), String>;
    async fn clear_split_tunnel_apps(&mut self) -> Result<(), String>;
    async fn set_geo_exclusion_enabled(&mut self, enabled: bool) -> Result<(), String>;
    async fn set_geo_exclusion_listen_port(&mut self, port: u16) -> Result<(), String>;
    async fn set_geo_exclusion_excluded_countries(
        &mut self,
        countries: Vec<String>,
    ) -> Result<(), String>;
    async fn list_gateways(&mut self, options: ListGatewaysOptions)
    -> Result<Vec<Gateway>, String>;
    async fn get_recent_gateways(
        &mut self,
        params: GetRecentGatewaysParams,
    ) -> Result<RecentGateways, String>;
    async fn refresh_account_state(&mut self, force: bool) -> Result<(), String>;
    async fn store_account(&mut self, request: ZeroizingStoreAccountRequest) -> Result<(), String>;
    async fn forget_account(&mut self) -> Result<(), String>;
    async fn get_account_identity(&mut self) -> Result<Option<String>, String>;
    async fn get_account_summary(&mut self) -> Result<Option<VpnAccountSummary>, String>;
    async fn get_account_links(&mut self, locale: String) -> Result<ParsedAccountLinks, String>;
}

type RpcEventStream = Pin<Box<dyn Stream<Item = Result<TunnelEvent, String>> + 'static>>;

impl SessionClient for RpcClient {
    type Events = RpcEventStream;

    async fn get_info(&mut self) -> Result<DaemonInfo, String> {
        RpcClient::get_info(self)
            .await
            .map(DaemonInfo::from)
            .map_err(rpc_error)
    }

    async fn get_config(&mut self) -> Result<VpnServiceConfig, String> {
        RpcClient::get_config(self).await.map_err(rpc_error)
    }

    async fn get_tunnel_state(&mut self) -> Result<TunnelState, String> {
        RpcClient::get_tunnel_state(self).await.map_err(rpc_error)
    }

    async fn get_account_state(&mut self) -> Result<AccountControllerState, String> {
        RpcClient::get_account_state(self).await.map_err(rpc_error)
    }

    async fn listen_to_events(&mut self) -> Result<Self::Events, String> {
        let stream = RpcClient::listen_to_events(self).await.map_err(rpc_error)?;
        Ok(Box::pin(stream.map(|item| item.map_err(rpc_error))))
    }

    async fn connect_tunnel(&mut self) -> Result<(), String> {
        RpcClient::connect_tunnel(self)
            .await
            .map(|_| ())
            .map_err(rpc_error)
    }

    async fn disconnect_tunnel(&mut self) -> Result<(), String> {
        RpcClient::disconnect_tunnel(self)
            .await
            .map(|_| ())
            .map_err(rpc_error)
    }

    async fn reconnect_tunnel(&mut self) -> Result<(), String> {
        RpcClient::reconnect_tunnel(self)
            .await
            .map(|_| ())
            .map_err(rpc_error)
    }

    async fn set_enable_two_hop(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_two_hop(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_entry_point(&mut self, point: EntryPoint) -> Result<(), String> {
        RpcClient::set_entry_point(self, point)
            .await
            .map_err(rpc_error)
    }

    async fn set_exit_point(&mut self, point: ExitPoint) -> Result<(), String> {
        RpcClient::set_exit_point(self, point)
            .await
            .map_err(rpc_error)
    }

    async fn set_residential_exit(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_residential_exit(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_datacenter_exit(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_datacenter_exit(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_allow_lan(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_allow_lan(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_disable_ipv6(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_disable_ipv6(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_ad_blocking(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_ad_blocking(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_conflict_detection(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_conflict_detection(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_bridge_mode(&mut self, mode: BridgeMode) -> Result<(), String> {
        RpcClient::set_bridge_mode(self, mode)
            .await
            .map_err(rpc_error)
    }

    async fn set_lockdown_mode(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_lockdown_mode(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_auto_connect(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_auto_connect(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_netstack(&mut self, netstack: bool) -> Result<(), String> {
        RpcClient::set_netstack(self, netstack)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_custom_dns(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_custom_dns(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_custom_dns(&mut self, dns_servers: Vec<DnsServer>) -> Result<(), String> {
        RpcClient::set_custom_dns(self, dns_servers)
            .await
            .map_err(rpc_error)
    }

    async fn set_mixnet_traffic_config(
        &mut self,
        config: MixnetTrafficConfig,
    ) -> Result<(), String> {
        RpcClient::set_mixnet_traffic_config(self, config)
            .await
            .map_err(rpc_error)
    }

    async fn set_fronting_mode(&mut self, mode: FrontingMode) -> Result<(), String> {
        RpcClient::set_fronting_mode(self, mode)
            .await
            .map_err(rpc_error)
    }

    async fn set_transport_preference(
        &mut self,
        preference: Option<BridgeTransport>,
    ) -> Result<(), String> {
        RpcClient::set_transport_preference(self, preference)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_geo_location(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_geo_location(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_gateway_independence(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_gateway_independence(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn set_gateway_independence_notifications(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_gateway_independence_notifications(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn network_stats_set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        RpcClient::network_stats_set_enabled(self, enabled)
            .await
            .map_err(rpc_error)
    }

    async fn network_stats_allow_disconnected(&mut self, allow: bool) -> Result<(), String> {
        RpcClient::network_stats_allow_disconnected(self, allow)
            .await
            .map_err(rpc_error)
    }

    async fn network_stats_reset_seed(&mut self) -> Result<(), String> {
        RpcClient::network_stats_reset_seed(self, None)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_quad9(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_quad9(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn enable_socks5(
        &mut self,
        socks5_settings: Socks5Settings,
        http_rpc_settings: HttpRpcSettings,
        exit_point: ExitPoint,
    ) -> Result<(), String> {
        RpcClient::enable_socks5(self, socks5_settings, http_rpc_settings, exit_point)
            .await
            .map_err(rpc_error)
    }

    async fn disable_socks5(&mut self) -> Result<(), String> {
        RpcClient::disable_socks5(self).await.map_err(rpc_error)
    }

    async fn get_socks5_status(&mut self) -> Result<Socks5Status, String> {
        RpcClient::get_socks5_status(self).await.map_err(rpc_error)
    }

    async fn is_split_tunnel_supported(&mut self) -> Result<bool, String> {
        RpcClient::is_split_tunnel_supported(self)
            .await
            .map_err(rpc_error)
    }

    async fn set_enable_split_tunnel(&mut self, enable: bool) -> Result<(), String> {
        RpcClient::set_enable_split_tunnel(self, enable)
            .await
            .map_err(rpc_error)
    }

    async fn add_split_tunnel_app(&mut self, app: SplitApp) -> Result<(), String> {
        RpcClient::add_split_tunnel_app(self, app)
            .await
            .map_err(rpc_error)
    }

    async fn remove_split_tunnel_app(&mut self, app: SplitApp) -> Result<(), String> {
        RpcClient::remove_split_tunnel_app(self, app)
            .await
            .map_err(rpc_error)
    }

    async fn clear_split_tunnel_apps(&mut self) -> Result<(), String> {
        RpcClient::clear_split_tunnel_apps(self)
            .await
            .map_err(rpc_error)
    }

    async fn set_geo_exclusion_enabled(&mut self, enabled: bool) -> Result<(), String> {
        RpcClient::set_geo_exclusion_enabled(self, enabled)
            .await
            .map_err(rpc_error)
    }

    async fn set_geo_exclusion_listen_port(&mut self, port: u16) -> Result<(), String> {
        RpcClient::set_geo_exclusion_listen_port(self, port)
            .await
            .map_err(rpc_error)
    }

    async fn set_geo_exclusion_excluded_countries(
        &mut self,
        countries: Vec<String>,
    ) -> Result<(), String> {
        RpcClient::set_geo_exclusion_excluded_countries(self, countries)
            .await
            .map_err(rpc_error)
    }

    async fn list_gateways(
        &mut self,
        options: ListGatewaysOptions,
    ) -> Result<Vec<Gateway>, String> {
        RpcClient::list_gateways(self, options)
            .await
            .map_err(rpc_error)
    }

    async fn get_recent_gateways(
        &mut self,
        params: GetRecentGatewaysParams,
    ) -> Result<RecentGateways, String> {
        RpcClient::get_recent_gateways(self, params)
            .await
            .map_err(rpc_error)
    }

    async fn refresh_account_state(&mut self, force: bool) -> Result<(), String> {
        RpcClient::refresh_account_state(self, force)
            .await
            .map_err(rpc_error)
    }

    async fn store_account(&mut self, request: ZeroizingStoreAccountRequest) -> Result<(), String> {
        // Never forward raw daemon or transport error details from account
        // commands: a recovery phrase must not be able to leak into logs,
        // events or UI state. Every failure maps to a fixed non-secret code.
        let response = RpcClient::store_account(self, request)
            .await
            .map_err(|_err| ACCOUNT_RPC_FAILED_CODE.to_owned())?;
        match response.error {
            Some(error) => Err(account_error_code(&error).to_owned()),
            None => Ok(()),
        }
    }

    async fn forget_account(&mut self) -> Result<(), String> {
        let response = RpcClient::forget_account(self).await.map_err(rpc_error)?;
        match response.error {
            Some(error) => Err(account_error_code(&error).to_owned()),
            None => Ok(()),
        }
    }

    async fn get_account_identity(&mut self) -> Result<Option<String>, String> {
        RpcClient::get_account_identity(self)
            .await
            .map_err(rpc_error)
    }

    async fn get_account_summary(&mut self) -> Result<Option<VpnAccountSummary>, String> {
        RpcClient::get_account_summary(self)
            .await
            .map_err(rpc_error)
    }

    async fn get_account_links(&mut self, locale: String) -> Result<ParsedAccountLinks, String> {
        RpcClient::get_account_links(self, locale)
            .await
            .map_err(rpc_error)
    }
}

fn fail_session(emit: &Emitter, message: String) -> SessionEnd {
    if emit.send(BridgeEvent::Daemon(DaemonState::Down(message))) {
        SessionEnd::Reconnect
    } else {
        SessionEnd::Shutdown
    }
}

fn bridge_event_for(event: TunnelEvent) -> Option<BridgeEvent> {
    match event {
        TunnelEvent::NewState(state) => Some(BridgeEvent::TunnelState(state)),
        TunnelEvent::AccountState(state) => Some(BridgeEvent::AccountState(state)),
        TunnelEvent::ConfigChanged(config) => Some(BridgeEvent::Config(config)),
        // Not surfaced by the shell yet, but keep the stream flowing.
        TunnelEvent::MixnetState(_)
        | TunnelEvent::DiagnosticsSuggested(_)
        | TunnelEvent::ConflictDetected(_)
        | TunnelEvent::Pairing(_)
        | TunnelEvent::ApiRoutesChanged(_) => None,
    }
}

/// One daemon connection: fetch the snapshot, then multiplex the daemon event
/// stream with UI commands. A failed snapshot or event stream ends the
/// session with `Reconnect` so the supervisor retries after the backoff.
async fn run_session<C: SessionClient>(
    emit: &Emitter,
    commands: &mut UnboundedReceiver<Outgoing>,
    mut client: C,
    timeout: Duration,
) -> SessionEnd {
    // Snapshot first, exactly like the legacy `vpnd` spy loop. Every snapshot
    // RPC is bounded so a wedged daemon ends the session instead of leaving
    // the Connect panel blank.
    let info = match rpc_timeout(timeout, "get_info", client.get_info()).await {
        Ok(info) => info,
        Err(err) => {
            let err = snapshot_error(err);
            emit.trace(format_args!("get_info failed: {err}"));
            return fail_session(emit, format!("get_info failed: {err}"));
        }
    };
    emit.trace(format_args!(
        "daemon info: v{} · {} · git {}",
        info.version, info.network, info.git_commit
    ));
    if !emit.send(BridgeEvent::Daemon(daemon_state(info))) {
        return SessionEnd::Shutdown;
    }

    let config = match rpc_timeout(timeout, "get_config", client.get_config()).await {
        Ok(config) => config,
        Err(err) => {
            let err = snapshot_error(err);
            emit.trace(format_args!("get_config failed: {err}"));
            return fail_session(emit, format!("get_config failed: {err}"));
        }
    };
    emit.trace(format_args!("config received"));
    if !emit.send(BridgeEvent::Config(Box::new(config))) {
        return SessionEnd::Shutdown;
    }

    let state = match rpc_timeout(timeout, "get_tunnel_state", client.get_tunnel_state()).await {
        Ok(state) => state,
        Err(err) => {
            let err = snapshot_error(err);
            emit.trace(format_args!("get_tunnel_state failed: {err}"));
            return fail_session(emit, format!("get_tunnel_state failed: {err}"));
        }
    };
    emit.trace(format_args!("tunnel state: {state}"));
    if !emit.send(BridgeEvent::TunnelState(state)) {
        return SessionEnd::Shutdown;
    }

    let account = match rpc_timeout(timeout, "get_account_state", client.get_account_state()).await
    {
        Ok(state) => state,
        Err(err) => {
            let err = snapshot_error(err);
            emit.trace(format_args!("get_account_state failed: {err}"));
            return fail_session(emit, format!("get_account_state failed: {err}"));
        }
    };
    emit.trace(format_args!("account state: {account:?}"));
    if !emit.send(BridgeEvent::AccountState(account)) {
        return SessionEnd::Shutdown;
    }

    let mut events = match rpc_timeout(timeout, "listen_to_events", client.listen_to_events()).await
    {
        Ok(events) => events,
        Err(err) => {
            let err = snapshot_error(err);
            emit.trace(format_args!("listen_to_events failed: {err}"));
            return fail_session(emit, format!("listen_to_events failed: {err}"));
        }
    };
    emit.trace(format_args!("listening for tunnel events"));

    // Reconcile poll: the event stream is the primary state source, but a
    // single missed/dropped tunnel event would otherwise leave the UI
    // showing a stale state indefinitely. Re-querying `get_tunnel_state`
    // every 30s self-heals that at negligible cost. The first interval
    // tick fires immediately, so consume it (the snapshot above just ran).
    let mut reconcile = tokio::time::interval(Duration::from_secs(30));
    reconcile.tick().await;

    let mut queued: VecDeque<Outgoing> = VecDeque::new();
    loop {
        if let Some(outgoing) = queued.pop_front() {
            match run_command(
                emit,
                &mut client,
                outgoing,
                &mut events,
                commands,
                &mut queued,
                timeout,
            )
            .await
            {
                CommandFlow::Continue => continue,
                CommandFlow::Shutdown => return SessionEnd::Shutdown,
                CommandFlow::Reconnect => return SessionEnd::Reconnect,
            }
        }

        tokio::select! {
            item = events.next() => {
                match handle_stream_item(emit, item) {
                    StreamFlow::Continue => {}
                    StreamFlow::Shutdown => return SessionEnd::Shutdown,
                    StreamFlow::Reconnect => return SessionEnd::Reconnect,
                }
            }
            outgoing = commands.recv() => {
                let Some(outgoing) = outgoing else {
                    return SessionEnd::Shutdown;
                };
                queued.push_back(outgoing);
            }
            _ = reconcile.tick() => {
                match rpc_timeout(timeout, "get_tunnel_state", client.get_tunnel_state()).await {
                    Ok(state) => {
                        if !emit.send(BridgeEvent::TunnelState(state)) {
                            return SessionEnd::Shutdown;
                        }
                    }
                    Err(err) => {
                        let err = snapshot_error(err);
                        emit.trace(format_args!("reconcile get_tunnel_state failed: {err}"));
                        return SessionEnd::Reconnect;
                    }
                }
            }
        }
    }
}

enum CommandFlow {
    Continue,
    Shutdown,
    Reconnect,
}

/// Runs a single command while continuing to poll the daemon event stream and
/// queue later commands, preserving command order. A per-RPC timeout tears the
/// session down so `supervise` reconnects.
#[allow(clippy::too_many_arguments)]
async fn run_command<C: SessionClient>(
    emit: &Emitter,
    client: &mut C,
    outgoing: Outgoing,
    events: &mut C::Events,
    commands: &mut UnboundedReceiver<Outgoing>,
    queued: &mut VecDeque<Outgoing>,
    timeout: Duration,
) -> CommandFlow {
    let id = outgoing.id;
    let command = outgoing.command.label();
    emit.trace(format_args!("command #{id} {command}"));
    let future = execute_command(client, outgoing.command, timeout);
    tokio::pin!(future);

    loop {
        tokio::select! {
            result = &mut future => {
                match result {
                    Ok(output) => {
                        emit.trace(format_args!("command #{id} {command} ok"));
                        if !emit.send(BridgeEvent::CommandResult {
                            id,
                            command,
                            result: Ok(output),
                        }) {
                            return CommandFlow::Shutdown;
                        }
                    }
                    Err(CommandFailure::Rpc(err)) => {
                        emit.trace(format_args!("command #{id} {command} failed: {err}"));
                        if !emit.send(BridgeEvent::CommandResult {
                            id,
                            command,
                            result: Err(err),
                        }) {
                            return CommandFlow::Shutdown;
                        }
                    }
                    Err(CommandFailure::Timeout(what)) => {
                        let message = format!("{what} timed out");
                        emit.trace(format_args!("command #{id} {command} failed: {message}"));
                        if !emit.send(BridgeEvent::CommandResult {
                            id,
                            command,
                            result: Err(REQUEST_TIMEOUT_CODE.to_owned()),
                        }) {
                            return CommandFlow::Shutdown;
                        }
                        return match fail_session(emit, message) {
                            SessionEnd::Shutdown => CommandFlow::Shutdown,
                            SessionEnd::Reconnect => CommandFlow::Reconnect,
                        };
                    }
                }
                return CommandFlow::Continue;
            }
            item = events.next() => {
                match handle_stream_item(emit, item) {
                    StreamFlow::Continue => {}
                    StreamFlow::Shutdown => return CommandFlow::Shutdown,
                    StreamFlow::Reconnect => return CommandFlow::Reconnect,
                }
            }
            extra = commands.recv() => match extra {
                Some(outgoing) => queued.push_back(outgoing),
                None => return CommandFlow::Shutdown,
            }
        }
    }
}

enum StreamFlow {
    Continue,
    Shutdown,
    Reconnect,
}

fn handle_stream_item(emit: &Emitter, item: Option<Result<TunnelEvent, String>>) -> StreamFlow {
    match item {
        Some(Ok(event)) => {
            emit.trace(format_args!("event: {event}"));
            match bridge_event_for(event) {
                Some(bridge_event) => {
                    if emit.send(bridge_event) {
                        StreamFlow::Continue
                    } else {
                        StreamFlow::Shutdown
                    }
                }
                None => StreamFlow::Continue,
            }
        }
        Some(Err(err)) => {
            emit.trace(format_args!("event stream error: {err}"));
            StreamFlow::Continue
        }
        None => {
            emit.trace(format_args!("event stream ended"));
            match fail_session(emit, "daemon event stream ended".to_owned()) {
                SessionEnd::Shutdown => StreamFlow::Shutdown,
                SessionEnd::Reconnect => StreamFlow::Reconnect,
            }
        }
    }
}

fn rpc_error(err: RpcError) -> String {
    match err {
        RpcError::Rpc(status) => {
            let message = status.message();
            if message.is_empty() {
                status.to_string()
            } else {
                message.to_owned()
            }
        }
        other => other.to_string(),
    }
}

/// Maps daemon account-command errors to stable, non-secret codes.
///
/// The daemon detail strings can contain validation output; mapping to fixed
/// codes guarantees a recovery phrase can never be echoed through logs, bridge
/// traces, notices or UI state. The UI maps these codes to friendly text.
pub fn account_error_code(error: &AccountCommandError) -> &'static str {
    match error {
        AccountCommandError::InvalidMnemonic(_) => "account-invalid-mnemonic",
        AccountCommandError::InvalidSecret(_) => "account-invalid-secret",
        AccountCommandError::ExistingAccount => "existing-account",
        AccountCommandError::NoAccountStored => "no-account-stored",
        AccountCommandError::NoDeviceStored => "no-device-stored",
        AccountCommandError::InsufficientFunds => "insufficient-funds",
        AccountCommandError::Offline => "offline",
        AccountCommandError::RateLimited => "rate-limited",
        _ => "account-error",
    }
}

#[derive(Debug)]
enum CommandFailure {
    Rpc(String),
    Timeout(&'static str),
}

/// Fixed error codes for Wave 5 settings commands. Daemon validation details
/// are mapped here so raw strings never reach bridge traces, events or the UI
/// (mirrors the account-command sanitization). The UI maps these codes to
/// friendly text in `app::friendly_error`.
pub const SETTINGS_RPC_FAILED_CODE: &str = "settings-rpc-failed";
pub const BRIDGE_TRANSPORT_DISABLED_CODE: &str = "bridge-transport-disabled";
pub const DNS_TOO_MANY_SERVERS_CODE: &str = "dns-too-many-servers";
pub const DNS_EMPTY_SERVER_NAME_CODE: &str = "dns-empty-server-name";

/// Remaps a raw RPC failure from a Wave 5 settings command into a closed set
/// of fixed codes: the transport-disabled rejection and the custom-DNS
/// validations become their own codes, timeouts pass through, and every other
/// raw string collapses to `SETTINGS_RPC_FAILED_CODE`.
///
/// Matching is keyword-based (all keywords of a group must appear, in any
/// order) rather than exact-phrase-based, so daemon rewordings still map to
/// the specific code. It stays a closed set: unmatched text never leaks.
pub fn sanitize_setting_error(err: &str) -> String {
    let lower = err.trim().to_ascii_lowercase();
    let has = |keyword: &str| lower.contains(keyword);
    if has("timed out") || has("timeout") {
        return REQUEST_TIMEOUT_CODE.to_owned();
    }
    if (has("bridge") || has("transport")) && has("disabled") {
        return BRIDGE_TRANSPORT_DISABLED_CODE.to_owned();
    }
    if has("dns") && has("too many") {
        return DNS_TOO_MANY_SERVERS_CODE.to_owned();
    }
    if has("empty") && (has("server name") || has("hostname") || has("dns name")) {
        return DNS_EMPTY_SERVER_NAME_CODE.to_owned();
    }
    SETTINGS_RPC_FAILED_CODE.to_owned()
}

async fn rpc_timeout<T, F>(
    timeout: Duration,
    what: &'static str,
    future: F,
) -> Result<T, CommandFailure>
where
    F: Future<Output = Result<T, String>>,
{
    match tokio::time::timeout(timeout, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(CommandFailure::Rpc(err)),
        Err(_) => Err(CommandFailure::Timeout(what)),
    }
}

fn snapshot_error(err: CommandFailure) -> String {
    match err {
        CommandFailure::Rpc(err) => err,
        CommandFailure::Timeout(what) => format!("{what} timed out"),
    }
}

async fn execute_command<C: SessionClient>(
    client: &mut C,
    command: Command,
    timeout: Duration,
) -> Result<CommandOutput, CommandFailure> {
    let fixed_codes = command.uses_fixed_error_codes();
    let outcome = execute_command_inner(client, command, timeout).await;
    match outcome {
        // Wave 5 settings commands remap raw daemon/transport validation
        // strings into the closed set of fixed codes before they cross the
        // bridge, so raw text never reaches traces, events or notices.
        Err(CommandFailure::Rpc(err)) if fixed_codes => {
            Err(CommandFailure::Rpc(sanitize_setting_error(&err)))
        }
        other => other,
    }
}

/// Some daemon builds (e.g. the bundled 2026.18.0) do not implement the
/// `set_*_exit` RPCs and answer Unimplemented. The exit-class preference is
/// kept client-side on those builds, so that specific failure is tolerated
/// instead of surfacing as a "Set exit class failed" error.
fn exit_class_unimplemented(err: &str) -> bool {
    err.contains("not implemented")
        || err.contains("Unimplemented")
        || err.contains("unimplemented")
}

async fn set_exit_flag<C: SessionClient>(
    client: &mut C,
    timeout: Duration,
    what: &'static str,
    residential: bool,
    value: bool,
) -> Result<(), CommandFailure> {
    let result = if residential {
        rpc_timeout(timeout, what, client.set_residential_exit(value)).await
    } else {
        rpc_timeout(timeout, what, client.set_datacenter_exit(value)).await
    };
    match result {
        Err(CommandFailure::Rpc(err)) if exit_class_unimplemented(&err) => Ok(()),
        other => other,
    }
}

async fn execute_command_inner<C: SessionClient>(
    client: &mut C,
    command: Command,
    timeout: Duration,
) -> Result<CommandOutput, CommandFailure> {
    match command {
        Command::Connect => rpc_timeout(timeout, "connect", client.connect_tunnel())
            .await
            .map(|()| CommandOutput::Unit),
        Command::Disconnect => rpc_timeout(timeout, "disconnect", client.disconnect_tunnel())
            .await
            .map(|()| CommandOutput::Unit),
        Command::ReconnectTunnel => rpc_timeout(timeout, "reconnect", client.reconnect_tunnel())
            .await
            .map(|()| CommandOutput::Unit),
        Command::SetMode(mode) => rpc_timeout(
            timeout,
            "set mode",
            client.set_enable_two_hop(mode == TunnelType::Wireguard),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetEntryPoint(point) => {
            rpc_timeout(timeout, "set entry point", client.set_entry_point(point))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetExitPoint(point) => {
            rpc_timeout(timeout, "set exit point", client.set_exit_point(point))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetExitClass(class) => {
            let (want_residential, want_datacenter) = match class {
                ExitClass::Any => (false, false),
                ExitClass::Residential => (true, false),
                ExitClass::Datacenter => (false, true),
            };
            // Skip flag RPCs that already hold the desired value: some
            // daemon builds return Unimplemented for set_*_exit, and a
            // no-op class change must not fail (or abort a location
            // apply) over calls that would not change anything.
            // Disables go first so both flags are never on together.
            let current = rpc_timeout(timeout, "get config", client.get_config()).await?;
            if !want_residential && current.residential_exit {
                set_exit_flag(client, timeout, "set residential exit", true, false).await?;
            }
            if !want_datacenter && current.datacenter_exit {
                set_exit_flag(client, timeout, "set datacenter exit", false, false).await?;
            }
            if want_residential && !current.residential_exit {
                set_exit_flag(client, timeout, "set residential exit", true, true).await?;
            }
            if want_datacenter && !current.datacenter_exit {
                set_exit_flag(client, timeout, "set datacenter exit", false, true).await?;
            }
            Ok(CommandOutput::Unit)
        }
        Command::SetAllowLan(enabled) => {
            rpc_timeout(timeout, "set LAN access", client.set_allow_lan(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetDisableIpv6(enabled) => {
            rpc_timeout(timeout, "set IPv6", client.set_disable_ipv6(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetEnableAdBlocking(enabled) => rpc_timeout(
            timeout,
            "set ad blocking",
            client.set_enable_ad_blocking(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetEnableConflictDetection(enabled) => rpc_timeout(
            timeout,
            "set conflict detection",
            client.set_enable_conflict_detection(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetBridgeMode(mode) => {
            rpc_timeout(timeout, "set bridge mode", client.set_bridge_mode(mode))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetLockdownMode(enabled) => {
            rpc_timeout(timeout, "set lockdown", client.set_lockdown_mode(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetAutoConnect(enabled) => rpc_timeout(
            timeout,
            "set auto-connect",
            client.set_auto_connect(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetEnableTwoHop(enabled) => {
            rpc_timeout(timeout, "set two-hop", client.set_enable_two_hop(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetNetstack(enabled) => {
            rpc_timeout(timeout, "set netstack", client.set_netstack(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetEnableCustomDns(enabled) => rpc_timeout(
            timeout,
            "set custom DNS",
            client.set_enable_custom_dns(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetCustomDns(servers) => {
            rpc_timeout(timeout, "set DNS servers", client.set_custom_dns(servers))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetMixnetTraffic(config) => rpc_timeout(
            timeout,
            "set mixnet tuning",
            client.set_mixnet_traffic_config(config),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetFrontingMode(mode) => {
            rpc_timeout(timeout, "set fronting", client.set_fronting_mode(mode))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::SetTransportPreference(preference) => rpc_timeout(
            timeout,
            "set bridge transport",
            client.set_transport_preference(preference),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetEnableGeoLocation(enabled) => rpc_timeout(
            timeout,
            "set gateway geo-location",
            client.set_enable_geo_location(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetGatewayIndependence(enabled) => rpc_timeout(
            timeout,
            "set gateway independence",
            client.set_enable_gateway_independence(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetGatewayIndependenceNotifications(enabled) => rpc_timeout(
            timeout,
            "set gateway independence notifications",
            client.set_gateway_independence_notifications(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::NetworkStatsSetEnabled(enabled) => rpc_timeout(
            timeout,
            "set network statistics",
            client.network_stats_set_enabled(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::NetworkStatsAllowDisconnected(allow) => rpc_timeout(
            timeout,
            "set statistics when disconnected",
            client.network_stats_allow_disconnected(allow),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::NetworkStatsResetSeed => rpc_timeout(
            timeout,
            "reset statistics identity",
            client.network_stats_reset_seed(),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SetEnableQuad9(enabled) => {
            rpc_timeout(timeout, "set Quad9 DNS", client.set_enable_quad9(enabled))
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::EnableSocks5(socks5_settings, http_rpc_settings, exit_point) => rpc_timeout(
            timeout,
            "enable SOCKS5 proxy",
            client.enable_socks5(socks5_settings, http_rpc_settings, exit_point),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::DisableSocks5 => {
            rpc_timeout(timeout, "disable SOCKS5 proxy", client.disable_socks5())
                .await
                .map(|()| CommandOutput::Unit)
        }
        Command::GetSocks5Status => {
            rpc_timeout(timeout, "load SOCKS5 status", client.get_socks5_status())
                .await
                .map(CommandOutput::Socks5Status)
        }
        Command::SplitTunnelSetEnabled(enabled) => rpc_timeout(
            timeout,
            "set split tunneling",
            client.set_enable_split_tunnel(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SplitTunnelAddApp(path) => rpc_timeout(
            timeout,
            "add split tunnel app",
            client.add_split_tunnel_app(SplitApp::new(path)),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SplitTunnelRemoveApp(path) => rpc_timeout(
            timeout,
            "remove split tunnel app",
            client.remove_split_tunnel_app(SplitApp::new(path)),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SplitTunnelClear => rpc_timeout(
            timeout,
            "clear split tunnel apps",
            client.clear_split_tunnel_apps(),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::SplitTunnelSupported => rpc_timeout(
            timeout,
            "check split tunnel support",
            client.is_split_tunnel_supported(),
        )
        .await
        .map(CommandOutput::Bool),
        Command::GeoExclusionSetEnabled(enabled) => rpc_timeout(
            timeout,
            "set geo exclusion",
            client.set_geo_exclusion_enabled(enabled),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::GeoExclusionSetListenPort(port) => rpc_timeout(
            timeout,
            "set geo exclusion port",
            client.set_geo_exclusion_listen_port(port),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::GeoExclusionSetCountries(countries) => rpc_timeout(
            timeout,
            "set geo exclusion countries",
            client.set_geo_exclusion_excluded_countries(countries),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::ListGateways(gw_type) => rpc_timeout(
            timeout,
            "list gateways",
            client.list_gateways(ListGatewaysOptions {
                gw_type,
                user_agent: None,
            }),
        )
        .await
        .map(|gateways| CommandOutput::Gateways { gw_type, gateways }),
        Command::GetRecentGateways(tunnel_type) => rpc_timeout(
            timeout,
            "get recent gateways",
            client.get_recent_gateways(GetRecentGatewaysParams { tunnel_type }),
        )
        .await
        .map(|recent| CommandOutput::RecentGateways {
            tunnel_type,
            recent,
        }),
        Command::RefreshAccount => rpc_timeout(
            timeout,
            "refresh account",
            client.refresh_account_state(true),
        )
        .await
        .map(|()| CommandOutput::Unit),
        Command::AddAccount(secret) => {
            let request = ZeroizingStoreAccountRequest::vpn(secret.into_inner());
            match rpc_timeout(timeout, "add account", client.store_account(request)).await {
                Ok(()) => Ok(CommandOutput::Unit),
                Err(CommandFailure::Timeout(what)) => Err(CommandFailure::Timeout(what)),
                // Known fixed daemon account codes (invalid mnemonic, existing
                // account, offline, ...) pass through so the UI can show the
                // right message; unknown/raw strings are remapped so nothing
                // secret can reach trace/events/toasts.
                Err(CommandFailure::Rpc(err)) => Err(CommandFailure::Rpc(
                    sanitize_account_error_code(&err).to_owned(),
                )),
            }
        }
        Command::ForgetAccount => rpc_timeout(timeout, "forget device", client.forget_account())
            .await
            .map(|()| CommandOutput::Unit),
        Command::GetAccountState => {
            rpc_timeout(timeout, "get account state", client.get_account_state())
                .await
                .map(CommandOutput::AccountState)
        }
        Command::GetAccountId => {
            rpc_timeout(timeout, "get account ID", client.get_account_identity())
                .await
                .map(CommandOutput::AccountId)
        }
        Command::GetAccountSummary => {
            rpc_timeout(timeout, "get account summary", client.get_account_summary())
                .await
                .map(CommandOutput::AccountSummary)
        }
        Command::GetAccountLinks => rpc_timeout(
            timeout,
            "get account links",
            client.get_account_links("en".to_owned()),
        )
        .await
        .map(CommandOutput::AccountLinks),
    }
}

/// Classifies a freshly fetched info response against the daemon version
/// requirement from `vpnd_compat.toml`. Fail-closed: a missing or
/// unparseable requirement — or an unparseable daemon version — is a
/// version mismatch, never silently "compatible". (build.rs also refuses
/// to build without a requirement, so the missing-requirement arm is
/// defense in depth.) Security-relevant UI claims (lockdown, exit
/// classes) must not be presented against an unverified daemon.
fn daemon_state(info: DaemonInfo) -> DaemonState {
    let Some(requirement) = VPND_COMPAT_REQ else {
        return DaemonState::NonCompat {
            requirement: "a known daemon version (compatibility check unavailable)".to_owned(),
            info,
        };
    };
    let Ok(req) = semver::VersionReq::parse(requirement) else {
        return DaemonState::NonCompat {
            requirement: format!(
                "a valid version requirement (baked-in value {requirement:?} is unparseable)"
            ),
            info,
        };
    };
    let Ok(version) = semver::Version::parse(&info.version) else {
        return DaemonState::NonCompat {
            requirement: requirement.to_owned(),
            info,
        };
    };

    if req.matches(&version) {
        DaemonState::Ok(info)
    } else {
        DaemonState::NonCompat {
            info,
            requirement: requirement.to_owned(),
        }
    }
}

#[cfg(test)]
pub(crate) fn test_bridge_channels() -> (Bridge, UnboundedReceiver<Outgoing>, Sender<BridgeEvent>) {
    let (event_tx, event_rx) = mpsc::channel();
    let (cmd_tx, cmd_rx) = unbounded_channel();
    (
        Bridge {
            rx: event_rx,
            cmd_tx,
            retry: Arc::new(Notify::new()),
            next_id: AtomicU64::new(1),
        },
        cmd_rx,
        event_tx,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::task::{Context, Poll};

    use super::*;

    fn test_bridge() -> (Bridge, UnboundedReceiver<Outgoing>) {
        let (bridge, cmd_rx, _event_tx) = test_bridge_channels();
        (bridge, cmd_rx)
    }

    #[test]
    fn command_labels_are_stable() {
        assert_eq!(Command::Connect.label(), "Connect");
        assert_eq!(Command::Disconnect.label(), "Disconnect");
        assert_eq!(Command::SetMode(TunnelType::Mixnet).label(), "Change mode");
        assert_eq!(
            Command::SetEntryPoint(EntryPoint::Random).label(),
            "Set entry"
        );
        assert_eq!(Command::SetExitPoint(ExitPoint::Random).label(), "Set exit");
        assert_eq!(
            Command::SetExitClass(ExitClass::Residential).label(),
            "Set exit class"
        );
        assert_eq!(Command::SetAllowLan(true).label(), "Set LAN access");
        assert_eq!(Command::SetDisableIpv6(true).label(), "Set IPv6");
        assert_eq!(
            Command::SetEnableAdBlocking(true).label(),
            "Set ad blocking"
        );
        assert_eq!(
            Command::SetEnableConflictDetection(true).label(),
            "Set conflict detection"
        );
        assert_eq!(
            Command::SetBridgeMode(BridgeMode::Auto).label(),
            "Set bridge mode"
        );
        assert_eq!(Command::SetLockdownMode(true).label(), "Set lockdown");
        assert_eq!(Command::SetAutoConnect(true).label(), "Set auto-connect");
        assert_eq!(Command::SetEnableTwoHop(true).label(), "Set two-hop");
        assert_eq!(Command::SetNetstack(true).label(), "Set netstack");
        assert_eq!(Command::SetEnableCustomDns(true).label(), "Set custom DNS");
        assert_eq!(Command::SetCustomDns(Vec::new()).label(), "Set DNS servers");
        assert_eq!(
            Command::SetMixnetTraffic(MixnetTrafficConfig::default()).label(),
            "Set mixnet tuning"
        );
        assert_eq!(
            Command::SetFrontingMode(FrontingMode::OnRetry).label(),
            "Set fronting"
        );
        assert_eq!(
            Command::SetTransportPreference(Some(BridgeTransport::Quic)).label(),
            "Set bridge transport"
        );
        assert_eq!(
            Command::SetEnableGeoLocation(true).label(),
            "Set gateway geo-location"
        );
        assert_eq!(
            Command::SetGatewayIndependence(true).label(),
            "Set gateway independence"
        );
        assert_eq!(
            Command::SetGatewayIndependenceNotifications(true).label(),
            "Set gateway independence notifications"
        );
        assert_eq!(
            Command::NetworkStatsSetEnabled(true).label(),
            "Set network statistics"
        );
        assert_eq!(
            Command::NetworkStatsAllowDisconnected(true).label(),
            "Set statistics when disconnected"
        );
        assert_eq!(
            Command::SplitTunnelSetEnabled(true).label(),
            "Set split tunneling"
        );
        assert_eq!(
            Command::SplitTunnelAddApp("C:\\app.exe".to_owned()).label(),
            "Add split tunnel app"
        );
        assert_eq!(
            Command::SplitTunnelRemoveApp("C:\\app.exe".to_owned()).label(),
            "Remove split tunnel app"
        );
        assert_eq!(Command::SplitTunnelClear.label(), "Clear split tunnel apps");
        assert_eq!(
            Command::SplitTunnelSupported.label(),
            "Check split tunnel support"
        );
        assert_eq!(
            Command::GeoExclusionSetEnabled(true).label(),
            "Set geo exclusion"
        );
        assert_eq!(
            Command::GeoExclusionSetListenPort(1081).label(),
            "Set geo exclusion port"
        );
        assert_eq!(
            Command::GeoExclusionSetCountries(vec!["CN".to_owned()]).label(),
            "Set geo exclusion countries"
        );
        assert_eq!(
            Command::ListGateways(GatewayType::Wg).label(),
            "Load gateways"
        );
        assert_eq!(
            Command::GetRecentGateways(TunnelType::Wireguard).label(),
            "Load recent gateways"
        );
        assert_eq!(Command::RefreshAccount.label(), "Refresh account");
        assert_eq!(
            Command::AddAccount(SecretMnemonic::new("test".to_owned())).label(),
            "Add account"
        );
        assert_eq!(Command::ForgetAccount.label(), "Forget device");
        assert_eq!(Command::GetAccountState.label(), "Load account state");
        assert_eq!(Command::GetAccountId.label(), "Load account ID");
        assert_eq!(Command::GetAccountSummary.label(), "Load account summary");
        assert_eq!(Command::GetAccountLinks.label(), "Load account links");
    }

    #[test]
    fn exit_class_labels() {
        assert!(ExitClass::Any.is_any());
        assert!(!ExitClass::Residential.is_any());
        assert!(!ExitClass::Datacenter.is_any());
        assert_eq!(ExitClass::Any.label(), "Any");
        assert_eq!(ExitClass::Residential.label(), "Residential");
        assert_eq!(ExitClass::Datacenter.label(), "Datacenter");
        assert_eq!(ExitClass::default(), ExitClass::Any);
    }

    #[test]
    fn send_queues_commands_with_increasing_request_ids() {
        let (bridge, mut cmd_rx) = test_bridge();
        assert_eq!(bridge.send(Command::Connect), Some(1));
        assert_eq!(bridge.send(Command::SetAutoConnect(true)), Some(2));
        assert_eq!(bridge.send(Command::Disconnect), Some(3));

        let first = cmd_rx.try_recv().expect("connect queued");
        assert_eq!(first.id, 1);
        assert_eq!(first.command.label(), "Connect");

        let second = cmd_rx.try_recv().expect("auto-connect queued");
        assert_eq!(second.id, 2);
        assert_eq!(second.command.label(), "Set auto-connect");

        let third = cmd_rx.try_recv().expect("disconnect queued");
        assert_eq!(third.id, 3);
        assert_eq!(third.command.label(), "Disconnect");
    }

    #[test]
    fn send_returns_none_when_daemon_thread_is_gone() {
        let (bridge, cmd_rx) = test_bridge();
        drop(cmd_rx);
        assert_eq!(bridge.send(Command::Connect), None);
    }

    #[test]
    fn retry_wakes_the_wait_notify() {
        let (bridge, _cmd_rx) = test_bridge();
        bridge.retry();
        // `Notify::notify_one` stores one permit even with no waiter yet.
        let notified = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(async {
                tokio::time::timeout(Duration::from_millis(50), bridge.retry.notified()).await
            });
        assert!(notified.is_ok());
    }

    #[test]
    fn autostart_only_at_launch_when_pipe_unreachable() {
        // Launch + unreachable + not tried + enabled -> start.
        assert!(should_autostart_daemon(false, false, true, false, false));
        // Daemon already reached this process (mid-session drop): never.
        assert!(!should_autostart_daemon(true, false, true, false, false));
        // One attempt only.
        assert!(!should_autostart_daemon(false, true, true, false, false));
        // AuthDenied (service up, pipe refused): never prompt.
        assert!(!should_autostart_daemon(false, false, false, false, false));
        // Kill-switch.
        assert!(!should_autostart_daemon(false, false, true, true, false));
        // Suppressed (binary missing / recent attempt): never prompt.
        assert!(!should_autostart_daemon(false, false, true, false, true));
    }

    #[test]
    fn autostart_suppression_rules() {
        // Binary missing: always suppressed (repair card, no UAC loop).
        assert!(autostart_suppressed(false, None));
        assert!(autostart_suppressed(false, Some(999_999)));
        // Recent attempt: suppressed; old attempt: prompt again.
        assert!(autostart_suppressed(true, Some(10)));
        assert!(!autostart_suppressed(
            true,
            Some(AUTOSTART_SUPPRESS_SECS + 1)
        ));
        assert!(!autostart_suppressed(true, None));
    }

    #[cfg(windows)]
    #[test]
    fn autostart_launcher_is_hidden_elevated_sc_start_only() {
        let args = daemon_start_args();
        assert!(args.contains("sc.exe start"), "{args}");
        assert!(args.contains(DAEMON_SERVICE_NAME), "{args}");
        // Plain tokens only: nothing quotable for ShellExecute to misparse.
        assert!(!args.contains('"'), "{args}");
        assert!(!args.contains('\''), "{args}");
        // Never stop/restart an (about-to-be) running service.
        assert!(!args.contains("stop"), "{args}");
        assert!(!args.contains("restart"), "{args}");
    }

    struct FakeEvents {
        rx: UnboundedReceiver<Result<TunnelEvent, String>>,
    }

    impl Stream for FakeEvents {
        type Item = Result<TunnelEvent, String>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.rx.poll_recv(cx)
        }
    }

    /// Records when a cancelled `store_account` future drops its state.
    struct CancellationMarker(Arc<Mutex<Vec<String>>>);

    impl Drop for CancellationMarker {
        fn drop(&mut self) {
            if let Ok(mut calls) = self.0.lock() {
                calls.push("store_account_cancelled".to_owned());
            }
        }
    }

    struct FakeClient {
        events: Option<UnboundedReceiver<Result<TunnelEvent, String>>>,
        fail_config: bool,
        hang_config: bool,
        fail_tunnel: bool,
        fail_account: bool,
        store_account_error: Option<String>,
        store_account_hang: bool,
        /// Raw error returned by the next `set_transport_preference` call.
        transport_preference_error: Option<String>,
        /// Raw error returned by the next `set_custom_dns` call.
        custom_dns_error: Option<String>,
        /// Raw error returned by the next `set_mixnet_traffic_config` call.
        mixnet_traffic_error: Option<String>,
        /// Raw error returned by `set_residential_exit`/`set_datacenter_exit`.
        exit_class_error: Option<String>,
        calls: Arc<Mutex<Vec<String>>>,
        block_next: Arc<AtomicBool>,
        started: Arc<Notify>,
        gate: Arc<Notify>,
    }

    impl FakeClient {
        fn new(
            events: UnboundedReceiver<Result<TunnelEvent, String>>,
            block_next: bool,
        ) -> (
            Self,
            Arc<Mutex<Vec<String>>>,
            Arc<AtomicBool>,
            Arc<Notify>,
            Arc<Notify>,
        ) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let block = Arc::new(AtomicBool::new(block_next));
            let started = Arc::new(Notify::new());
            let gate = Arc::new(Notify::new());
            (
                Self {
                    events: Some(events),
                    fail_config: false,
                    hang_config: false,
                    fail_tunnel: false,
                    fail_account: false,
                    store_account_error: None,
                    store_account_hang: false,
                    transport_preference_error: None,
                    custom_dns_error: None,
                    mixnet_traffic_error: None,
                    exit_class_error: None,
                    calls: Arc::clone(&calls),
                    block_next: Arc::clone(&block),
                    started: Arc::clone(&started),
                    gate: Arc::clone(&gate),
                },
                calls,
                block,
                started,
                gate,
            )
        }

        async fn record(&self, name: &str) {
            self.calls.lock().unwrap().push(name.to_owned());
            if self.block_next.swap(false, Ordering::SeqCst) {
                self.started.notify_one();
                self.gate.notified().await;
            }
        }
    }

    impl SessionClient for FakeClient {
        type Events = FakeEvents;

        async fn get_info(&mut self) -> Result<DaemonInfo, String> {
            Ok(DaemonInfo {
                version: "2026.18.1".to_owned(),
                network: "mainnet".to_owned(),
                git_commit: "test".to_owned(),
            })
        }

        async fn get_config(&mut self) -> Result<VpnServiceConfig, String> {
            if self.hang_config {
                std::future::pending::<()>().await;
            }
            if self.fail_config {
                Err("config snapshot failed".to_owned())
            } else {
                Ok(VpnServiceConfig::default())
            }
        }

        async fn get_tunnel_state(&mut self) -> Result<TunnelState, String> {
            if self.fail_tunnel {
                Err("tunnel snapshot failed".to_owned())
            } else {
                Ok(TunnelState::Disconnected)
            }
        }

        async fn get_account_state(&mut self) -> Result<AccountControllerState, String> {
            if self.fail_account {
                Err("account snapshot failed".to_owned())
            } else {
                Ok(AccountControllerState::ReadyToConnect)
            }
        }

        async fn listen_to_events(&mut self) -> Result<Self::Events, String> {
            Ok(FakeEvents {
                rx: self.events.take().expect("fake event receiver"),
            })
        }

        async fn connect_tunnel(&mut self) -> Result<(), String> {
            self.record("connect").await;
            Ok(())
        }

        async fn disconnect_tunnel(&mut self) -> Result<(), String> {
            self.record("disconnect").await;
            Ok(())
        }

        async fn reconnect_tunnel(&mut self) -> Result<(), String> {
            self.record("reconnect").await;
            Ok(())
        }

        async fn set_enable_two_hop(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_two_hop").await;
            Ok(())
        }

        async fn set_entry_point(&mut self, _point: EntryPoint) -> Result<(), String> {
            self.record("set_entry_point").await;
            Ok(())
        }

        async fn set_exit_point(&mut self, _point: ExitPoint) -> Result<(), String> {
            self.record("set_exit_point").await;
            Ok(())
        }

        async fn set_residential_exit(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_residential_exit").await;
            match self.exit_class_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        async fn set_datacenter_exit(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_datacenter_exit").await;
            match self.exit_class_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        async fn set_allow_lan(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_allow_lan").await;
            Ok(())
        }

        async fn set_disable_ipv6(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_disable_ipv6").await;
            Ok(())
        }

        async fn set_enable_ad_blocking(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_ad_blocking").await;
            Ok(())
        }

        async fn set_enable_conflict_detection(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_conflict_detection").await;
            Ok(())
        }

        async fn set_bridge_mode(&mut self, _mode: BridgeMode) -> Result<(), String> {
            self.record("set_bridge_mode").await;
            Ok(())
        }

        async fn set_lockdown_mode(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_lockdown_mode").await;
            Ok(())
        }

        async fn set_auto_connect(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_auto_connect").await;
            Ok(())
        }

        async fn set_netstack(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_netstack").await;
            Ok(())
        }

        async fn set_enable_custom_dns(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_custom_dns").await;
            Ok(())
        }

        async fn set_custom_dns(&mut self, _servers: Vec<DnsServer>) -> Result<(), String> {
            self.record("set_custom_dns").await;
            match self.custom_dns_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        async fn set_mixnet_traffic_config(
            &mut self,
            _config: MixnetTrafficConfig,
        ) -> Result<(), String> {
            self.record("set_mixnet_traffic_config").await;
            match self.mixnet_traffic_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        async fn set_fronting_mode(&mut self, _mode: FrontingMode) -> Result<(), String> {
            self.record("set_fronting_mode").await;
            Ok(())
        }

        async fn set_transport_preference(
            &mut self,
            _preference: Option<BridgeTransport>,
        ) -> Result<(), String> {
            self.record("set_transport_preference").await;
            match self.transport_preference_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        async fn set_enable_geo_location(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_geo_location").await;
            Ok(())
        }

        async fn set_enable_gateway_independence(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_gateway_independence").await;
            Ok(())
        }

        async fn set_gateway_independence_notifications(
            &mut self,
            _enable: bool,
        ) -> Result<(), String> {
            self.record("set_gateway_independence_notifications").await;
            Ok(())
        }

        async fn network_stats_set_enabled(&mut self, _enabled: bool) -> Result<(), String> {
            self.record("network_stats_set_enabled").await;
            Ok(())
        }

        async fn network_stats_allow_disconnected(&mut self, _allow: bool) -> Result<(), String> {
            self.record("network_stats_allow_disconnected").await;
            Ok(())
        }

        async fn network_stats_reset_seed(&mut self) -> Result<(), String> {
            self.record("network_stats_reset_seed").await;
            Ok(())
        }

        async fn set_enable_quad9(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_quad9").await;
            Ok(())
        }

        async fn enable_socks5(
            &mut self,
            _socks5_settings: Socks5Settings,
            _http_rpc_settings: HttpRpcSettings,
            _exit_point: ExitPoint,
        ) -> Result<(), String> {
            self.record("enable_socks5").await;
            Ok(())
        }

        async fn disable_socks5(&mut self) -> Result<(), String> {
            self.record("disable_socks5").await;
            Ok(())
        }

        async fn get_socks5_status(&mut self) -> Result<Socks5Status, String> {
            self.record("get_socks5_status").await;
            Ok(Socks5Status {
                state: nym_vpn_lib_types::Socks5State::Disabled,
                socks5_settings: Socks5Settings {
                    listen_address: None,
                },
                http_rpc_settings: HttpRpcSettings {
                    listen_address: None,
                },
                error_message: None,
                active_connections: 0,
            })
        }

        async fn is_split_tunnel_supported(&mut self) -> Result<bool, String> {
            self.record("is_split_tunnel_supported").await;
            Ok(true)
        }

        async fn set_enable_split_tunnel(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_enable_split_tunnel").await;
            Ok(())
        }

        async fn add_split_tunnel_app(&mut self, _app: SplitApp) -> Result<(), String> {
            self.record("add_split_tunnel_app").await;
            Ok(())
        }

        async fn remove_split_tunnel_app(&mut self, _app: SplitApp) -> Result<(), String> {
            self.record("remove_split_tunnel_app").await;
            Ok(())
        }

        async fn clear_split_tunnel_apps(&mut self) -> Result<(), String> {
            self.record("clear_split_tunnel_apps").await;
            Ok(())
        }

        async fn set_geo_exclusion_enabled(&mut self, _enabled: bool) -> Result<(), String> {
            self.record("set_geo_exclusion_enabled").await;
            Ok(())
        }

        async fn set_geo_exclusion_listen_port(&mut self, _port: u16) -> Result<(), String> {
            self.record("set_geo_exclusion_listen_port").await;
            Ok(())
        }

        async fn set_geo_exclusion_excluded_countries(
            &mut self,
            _countries: Vec<String>,
        ) -> Result<(), String> {
            self.record("set_geo_exclusion_excluded_countries").await;
            Ok(())
        }

        async fn list_gateways(
            &mut self,
            _options: ListGatewaysOptions,
        ) -> Result<Vec<Gateway>, String> {
            self.record("list_gateways").await;
            Ok(Vec::new())
        }

        async fn get_recent_gateways(
            &mut self,
            _params: GetRecentGatewaysParams,
        ) -> Result<RecentGateways, String> {
            self.record("get_recent_gateways").await;
            Err("not used in test".to_owned())
        }

        async fn refresh_account_state(&mut self, _force: bool) -> Result<(), String> {
            self.record("refresh_account_state").await;
            Ok(())
        }

        async fn store_account(
            &mut self,
            request: ZeroizingStoreAccountRequest,
        ) -> Result<(), String> {
            if self.store_account_hang {
                let marker = CancellationMarker(Arc::clone(&self.calls));
                std::future::pending::<()>().await;
                // Keeps both the marker and the zeroizing request alive
                // across the await so timeout cancellation drops them here.
                drop(marker);
                drop(request);
                return Ok(());
            }
            // Deliberately ignore the request contents: tests only record the
            // RPC method name, never the recovery phrase.
            drop(request);
            if let Some(error) = self.store_account_error.clone() {
                self.record("store_account").await;
                return Err(error);
            }
            self.record("store_account").await;
            Ok(())
        }

        async fn forget_account(&mut self) -> Result<(), String> {
            self.record("forget_account").await;
            Ok(())
        }

        async fn get_account_identity(&mut self) -> Result<Option<String>, String> {
            self.record("get_account_identity").await;
            Ok(Some("test-account-id".to_owned()))
        }

        async fn get_account_summary(&mut self) -> Result<Option<VpnAccountSummary>, String> {
            self.record("get_account_summary").await;
            Ok(None)
        }

        async fn get_account_links(
            &mut self,
            _locale: String,
        ) -> Result<ParsedAccountLinks, String> {
            self.record("get_account_links").await;
            Ok(ParsedAccountLinks {
                sign_up: "https://example.invalid/sign-up".to_owned(),
                sign_in: "https://example.invalid/sign-in".to_owned(),
                account: None,
            })
        }
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    }

    fn test_emitter() -> (Emitter, Receiver<BridgeEvent>) {
        let (tx, rx) = mpsc::channel();
        (
            Emitter {
                tx,
                ctx: egui::Context::default(),
                trace: false,
                trace_log: None,
            },
            rx,
        )
    }

    fn test_emitter_with_trace_log() -> (Emitter, Receiver<BridgeEvent>, Arc<Mutex<Vec<String>>>) {
        let (tx, rx) = mpsc::channel();
        let log = Arc::new(Mutex::new(Vec::new()));
        (
            Emitter {
                tx,
                ctx: egui::Context::default(),
                trace: true,
                trace_log: Some(Arc::clone(&log)),
            },
            rx,
            log,
        )
    }

    async fn drive_until<F>(session: &mut Pin<&mut F>, mut ready: impl FnMut() -> bool)
    where
        F: Future<Output = SessionEnd>,
    {
        for _ in 0..10_000 {
            if ready() {
                return;
            }
            tokio::select! {
                biased;
                end = session.as_mut() => panic!("session ended while waiting: {end:?}"),
                _ = tokio::task::yield_now() => {}
            }
        }
        panic!("condition not reached while driving session");
    }

    #[test]
    fn spawn_failure_emits_down_and_closes_command_channel() {
        let bridge = Bridge::spawn_with(egui::Context::default(), false, |job| {
            drop(job);
            Err(std::io::Error::other("simulated spawn failure"))
        });
        let events: Vec<BridgeEvent> = bridge.events().collect();
        assert!(
            matches!(
                events.first(),
                Some(BridgeEvent::Daemon(DaemonState::Down(message)))
                    if message.contains("simulated spawn failure")
            ),
            "spawn failure must surface DaemonState::Down, got {events:?}"
        );
        assert!(!bridge.is_alive());
        assert_eq!(bridge.send(Command::Connect), None);
    }

    #[test]
    fn snapshot_failures_are_session_failures() {
        test_runtime().block_on(async {
            for (kind, fail_config, fail_tunnel, fail_account) in [
                ("config", true, false, false),
                ("tunnel", false, true, false),
                ("account", false, false, true),
            ] {
                let (emit, ui_rx) = test_emitter();
                let (_cmd_tx, mut cmd_rx) = unbounded_channel();
                let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
                let (mut fake, _, _, _, _) = FakeClient::new(ev_rx, false);
                fake.fail_config = fail_config;
                fake.fail_tunnel = fail_tunnel;
                fake.fail_account = fail_account;

                let end = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(100)).await;
                assert_eq!(end, SessionEnd::Reconnect, "snapshot failure: {kind}");
                let events: Vec<BridgeEvent> = ui_rx.try_iter().collect();
                assert!(
                    events.iter().any(|event| matches!(
                        event,
                        BridgeEvent::Daemon(DaemonState::Down(message))
                            if message.contains(kind)
                    )),
                    "snapshot failure {kind} should report Daemon Down, got {events:?}"
                );
            }
        });
    }

    #[test]
    fn snapshot_timeout_is_session_failure() {
        test_runtime().block_on(async {
            let (emit, ui_rx) = test_emitter();
            let (_cmd_tx, mut cmd_rx) = unbounded_channel();
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, _, _, _, _) = FakeClient::new(ev_rx, false);
            fake.hang_config = true;

            let end = tokio::time::timeout(
                Duration::from_secs(1),
                run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(30)),
            )
            .await
            .expect("hung snapshot RPC must time out");
            assert_eq!(end, SessionEnd::Reconnect);
            let events: Vec<BridgeEvent> = ui_rx.try_iter().collect();
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    BridgeEvent::Daemon(DaemonState::Down(message))
                        if message.contains("get_config") && message.contains("timed out")
                )),
                "snapshot timeout should report Daemon Down, got {events:?}"
            );
        });
    }

    #[test]
    fn commands_run_in_order_while_events_are_consumed() {
        test_runtime().block_on(async {
            let (emit, ui_rx) = test_emitter();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (fake, calls, _block, started, gate) = FakeClient::new(ev_rx, true);

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(500));
            tokio::pin!(session);

            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::SetExitClass(ExitClass::Datacenter),
                })
                .unwrap();
            cmd_tx
                .send(Outgoing {
                    id: 2,
                    command: Command::SetExitPoint(ExitPoint::Random),
                })
                .unwrap();

            tokio::select! {
                _ = started.notified() => {}
                end = &mut session => panic!("session ended before command started: {end:?}"),
            }

            let mut received: Vec<BridgeEvent> = ui_rx.try_iter().collect();
            // While command #1 is blocked in-flight, a daemon event must still
            // be consumed and forwarded to the UI.
            ev_tx
                .send(Ok(TunnelEvent::AccountState(
                    AccountControllerState::Decentralised,
                )))
                .unwrap();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received.iter().any(|event| {
                    matches!(
                        event,
                        BridgeEvent::AccountState(AccountControllerState::Decentralised)
                    )
                })
            })
            .await;

            gate.notify_one();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received
                    .iter()
                    .filter(|event| matches!(event, BridgeEvent::CommandResult { .. }))
                    .count()
                    >= 2
            })
            .await;

            let result_ids: Vec<RequestId> = received
                .iter()
                .filter_map(|event| match event {
                    BridgeEvent::CommandResult {
                        id, result: Ok(_), ..
                    } => Some(*id),
                    _ => None,
                })
                .collect();
            assert_eq!(result_ids, vec![1, 2]);
            // SetExitClass(Datacenter) against default flags (both off)
            // only needs the datacenter RPC; residential is already off.
            assert_eq!(
                &*calls.lock().unwrap(),
                &["set_datacenter_exit", "set_exit_point"]
            );

            drop(ev_tx);
            let end = tokio::time::timeout(Duration::from_secs(1), &mut session)
                .await
                .expect("session should finish after stream closes");
            assert_eq!(end, SessionEnd::Reconnect);
        });
    }

    #[test]
    fn rpc_timeout_reports_error_and_tears_down_session() {
        test_runtime().block_on(async {
            let (emit, ui_rx) = test_emitter();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (fake, _calls, _block, _started, _gate) = FakeClient::new(ev_rx, true);

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(30));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 7,
                    command: Command::Connect,
                })
                .unwrap();

            let end = tokio::time::timeout(Duration::from_secs(1), &mut session)
                .await
                .expect("hung RPC must time out and end the session");
            assert_eq!(end, SessionEnd::Reconnect);

            let events: Vec<BridgeEvent> = ui_rx.try_iter().collect();
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    BridgeEvent::CommandResult {
                        id: 7,
                        result: Err(message),
                        ..
                    } if message.contains("timed out")
                )),
                "timed-out command should report an error, got {events:?}"
            );
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    BridgeEvent::Daemon(DaemonState::Down(message))
                        if message.contains("timed out")
                )),
                "RPC timeout must tear down the session, got {events:?}"
            );
        });
    }

    #[test]
    fn account_commands_map_to_expected_rpcs() {
        test_runtime().block_on(async {
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _, _, _) = FakeClient::new(ev_rx, false);
            let timeout = Duration::from_millis(100);

            let output = execute_command(
                &mut fake,
                Command::AddAccount(SecretMnemonic::new("dummy phrase".to_owned())),
                timeout,
            )
            .await
            .expect("add account");
            assert!(matches!(output, CommandOutput::Unit));

            let output = execute_command(&mut fake, Command::ForgetAccount, timeout)
                .await
                .expect("forget account");
            assert!(matches!(output, CommandOutput::Unit));

            let output = execute_command(&mut fake, Command::GetAccountState, timeout)
                .await
                .expect("account state");
            assert!(matches!(
                output,
                CommandOutput::AccountState(AccountControllerState::ReadyToConnect)
            ));

            let output = execute_command(&mut fake, Command::GetAccountId, timeout)
                .await
                .expect("account id");
            assert!(matches!(
                output,
                CommandOutput::AccountId(Some(id)) if id == "test-account-id"
            ));

            let output = execute_command(&mut fake, Command::GetAccountSummary, timeout)
                .await
                .expect("account summary");
            assert!(matches!(output, CommandOutput::AccountSummary(None)));

            let output = execute_command(&mut fake, Command::GetAccountLinks, timeout)
                .await
                .expect("account links");
            assert!(matches!(
                output,
                CommandOutput::AccountLinks(ParsedAccountLinks { sign_up, sign_in, .. })
                    if sign_up == "https://example.invalid/sign-up"
                        && sign_in == "https://example.invalid/sign-in"
            ));

            assert_eq!(
                &*calls.lock().unwrap(),
                &[
                    "store_account",
                    "forget_account",
                    "get_account_identity",
                    "get_account_summary",
                    "get_account_links",
                ]
            );
        });
    }

    #[test]
    fn settings_commands_map_to_expected_rpcs() {
        test_runtime().block_on(async {
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _, _, _) = FakeClient::new(ev_rx, false);
            let timeout = Duration::from_millis(100);

            for command in [
                Command::SetLockdownMode(true),
                Command::SetAutoConnect(true),
                Command::SetAllowLan(true),
                Command::SetDisableIpv6(true),
                Command::SetEnableAdBlocking(true),
                Command::SetEnableConflictDetection(true),
                Command::SetBridgeMode(BridgeMode::Auto),
                Command::SetExitClass(ExitClass::Datacenter),
            ] {
                let output = execute_command(&mut fake, command, timeout)
                    .await
                    .expect("settings command");
                assert!(matches!(output, CommandOutput::Unit));
            }

            assert_eq!(
                &*calls.lock().unwrap(),
                &[
                    "set_lockdown_mode",
                    "set_auto_connect",
                    "set_allow_lan",
                    "set_disable_ipv6",
                    "set_enable_ad_blocking",
                    "set_enable_conflict_detection",
                    "set_bridge_mode",
                    // SetExitClass(Datacenter) vs default flags: only the
                    // datacenter RPC is needed (residential already off).
                    "set_datacenter_exit",
                ]
            );
        });
    }

    #[test]
    fn set_exit_class_noop_sends_no_flag_rpcs() {
        // Daemon flags already match the desired class (default config:
        // both off, i.e. Any): no set_*_exit RPC may be issued — some
        // daemon builds return Unimplemented for them, and a no-op must
        // not fail.
        test_runtime().block_on(async {
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _, _, _) = FakeClient::new(ev_rx, false);
            let output = execute_command(
                &mut fake,
                Command::SetExitClass(ExitClass::Any),
                Duration::from_millis(100),
            )
            .await
            .expect("no-op exit class");
            assert!(matches!(output, CommandOutput::Unit));
            assert!(
                calls.lock().unwrap().is_empty(),
                "no flag RPCs expected, got {:?}",
                *calls.lock().unwrap()
            );
        });
    }

    #[test]
    fn set_exit_class_unimplemented_is_tolerated() {
        // Older daemon builds answer Unimplemented for set_*_exit; a real
        // class change (Residential vs default flags) must degrade to a
        // client-side preference instead of surfacing an error.
        test_runtime().block_on(async {
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _, _, _) = FakeClient::new(ev_rx, false);
            fake.exit_class_error =
                Some("code: 'Operation is not implemented or not supported'".to_owned());
            let output = execute_command(
                &mut fake,
                Command::SetExitClass(ExitClass::Residential),
                Duration::from_millis(100),
            )
            .await
            .expect("unimplemented exit class tolerated");
            assert!(matches!(output, CommandOutput::Unit));
            assert_eq!(&*calls.lock().unwrap(), &["set_residential_exit"]);
        });
    }

    #[test]
    fn wave5_settings_commands_map_to_expected_rpcs() {
        test_runtime().block_on(async {
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _, _, _) = FakeClient::new(ev_rx, false);
            let timeout = Duration::from_millis(100);

            for command in [
                Command::SetEnableTwoHop(false),
                Command::SetNetstack(true),
                Command::SetEnableCustomDns(true),
                Command::SetCustomDns(vec![plain_dns("1.1.1.1")]),
                Command::SetMixnetTraffic(MixnetTrafficConfig::default()),
                Command::SetFrontingMode(FrontingMode::Always),
                Command::SetTransportPreference(Some(BridgeTransport::Quic)),
                Command::SetTransportPreference(None),
                Command::SetEnableGeoLocation(false),
                Command::SetGatewayIndependence(true),
                Command::SetGatewayIndependenceNotifications(true),
                Command::NetworkStatsSetEnabled(true),
                Command::NetworkStatsAllowDisconnected(false),
                Command::SplitTunnelSetEnabled(true),
                Command::SplitTunnelAddApp("C:\\a.exe".to_owned()),
                Command::SplitTunnelRemoveApp("C:\\a.exe".to_owned()),
                Command::SplitTunnelClear,
                Command::SplitTunnelSupported,
                Command::GeoExclusionSetEnabled(true),
                Command::GeoExclusionSetListenPort(1081),
                Command::GeoExclusionSetCountries(vec!["CN".to_owned()]),
                Command::NetworkStatsResetSeed,
                Command::SetEnableQuad9(true),
                Command::EnableSocks5(
                    Socks5Settings {
                        listen_address: "127.0.0.1:1080".parse().ok(),
                    },
                    HttpRpcSettings {
                        listen_address: None,
                    },
                    ExitPoint::Country {
                        two_letter_iso_country_code: "AU".to_owned(),
                    },
                ),
                Command::DisableSocks5,
                Command::GetSocks5Status,
            ] {
                let output = execute_command(&mut fake, command, timeout)
                    .await
                    .expect("wave 5 settings command");
                assert!(matches!(
                    output,
                    CommandOutput::Unit
                        | CommandOutput::Bool(true)
                        | CommandOutput::Socks5Status(_)
                ));
            }

            assert_eq!(
                &*calls.lock().unwrap(),
                &[
                    "set_enable_two_hop",
                    "set_netstack",
                    "set_enable_custom_dns",
                    "set_custom_dns",
                    "set_mixnet_traffic_config",
                    "set_fronting_mode",
                    "set_transport_preference",
                    "set_transport_preference",
                    "set_enable_geo_location",
                    "set_enable_gateway_independence",
                    "set_gateway_independence_notifications",
                    "network_stats_set_enabled",
                    "network_stats_allow_disconnected",
                    "set_enable_split_tunnel",
                    "add_split_tunnel_app",
                    "remove_split_tunnel_app",
                    "clear_split_tunnel_apps",
                    "is_split_tunnel_supported",
                    "set_geo_exclusion_enabled",
                    "set_geo_exclusion_listen_port",
                    "set_geo_exclusion_excluded_countries",
                    "network_stats_reset_seed",
                    "set_enable_quad9",
                    "enable_socks5",
                    "disable_socks5",
                    "get_socks5_status",
                ]
            );
        });
    }

    fn plain_dns(address: &str) -> DnsServer {
        DnsServer::Plain {
            address: address.parse().expect("test IP"),
            port: None,
            ip_proto: nym_vpn_lib_types::PlainDnsProtocol::Udp,
        }
    }

    #[test]
    fn wave5_setting_errors_are_sanitized_to_fixed_codes() {
        // Daemon transport rejection.
        assert_eq!(
            sanitize_setting_error("TLS/SSH bridge transports are disabled on this network"),
            BRIDGE_TRANSPORT_DISABLED_CODE
        );
        // Daemon DNS validations (thiserror strings).
        assert_eq!(
            sanitize_setting_error("Too many DNS servers (6), at most 5 are supported"),
            DNS_TOO_MANY_SERVERS_CODE
        );
        assert_eq!(
            sanitize_setting_error("Empty server name is not supported (1.1.1.1)"),
            DNS_EMPTY_SERVER_NAME_CODE
        );
        // Timeouts keep their existing code; unknown raw strings collapse.
        assert_eq!(
            sanitize_setting_error("Request timed out"),
            REQUEST_TIMEOUT_CODE
        );
        assert_eq!(
            sanitize_setting_error("raw transport detail with dummy phrase"),
            SETTINGS_RPC_FAILED_CODE
        );
    }

    #[test]
    fn setting_error_sanitization_survives_daemon_rewording() {
        // Reworded variants of the same daemon validations still map to
        // their specific codes (keyword groups, any order/casing).
        assert_eq!(
            sanitize_setting_error("Bridge transports are currently disabled"),
            BRIDGE_TRANSPORT_DISABLED_CODE
        );
        assert_eq!(
            sanitize_setting_error("transport layer disabled by network policy"),
            BRIDGE_TRANSPORT_DISABLED_CODE
        );
        assert_eq!(
            sanitize_setting_error("Maximum of 5 DNS servers exceeded: too many entries provided"),
            DNS_TOO_MANY_SERVERS_CODE
        );
        assert_eq!(
            sanitize_setting_error("DNS entry rejected: empty hostname"),
            DNS_EMPTY_SERVER_NAME_CODE
        );
        assert_eq!(
            sanitize_setting_error("request timeout after 30s"),
            REQUEST_TIMEOUT_CODE
        );
        assert_eq!(
            sanitize_setting_error("OPERATION TIMED OUT"),
            REQUEST_TIMEOUT_CODE
        );

        // Partial keyword matches stay generic (closed set, no leaks).
        assert_eq!(
            sanitize_setting_error("feature disabled"),
            SETTINGS_RPC_FAILED_CODE
        );
        assert_eq!(
            sanitize_setting_error("too many connections"),
            SETTINGS_RPC_FAILED_CODE
        );
        assert_eq!(
            sanitize_setting_error("empty response from daemon"),
            SETTINGS_RPC_FAILED_CODE
        );
        assert_eq!(
            sanitize_setting_error("bridge unavailable"),
            SETTINGS_RPC_FAILED_CODE
        );
    }

    #[test]
    fn wave5_setting_errors_never_leak_raw_text_through_bridge() {
        test_runtime().block_on(async {
            let (emit, ui_rx, trace_log) = test_emitter_with_trace_log();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, _calls, _block, _started, _gate) = FakeClient::new(ev_rx, false);
            fake.transport_preference_error = Some(
                "TLS/SSH bridge transports are disabled on this network (dummy detail)".to_owned(),
            );

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(500));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::SetTransportPreference(Some(BridgeTransport::Tls)),
                })
                .unwrap();

            let mut received = Vec::new();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received.iter().any(|event| {
                    matches!(
                        event,
                        BridgeEvent::CommandResult {
                            id: 1,
                            result: Err(_),
                            ..
                        }
                    )
                })
            })
            .await;

            let result = received
                .iter()
                .find_map(|event| match event {
                    BridgeEvent::CommandResult {
                        id: 1,
                        result: Err(err),
                        ..
                    } => Some(err.clone()),
                    _ => None,
                })
                .expect("transport failure result");
            assert_eq!(result, BRIDGE_TRANSPORT_DISABLED_CODE);
            for event in &received {
                let debug = format!("{event:?}");
                assert!(
                    !debug.contains("dummy detail"),
                    "raw daemon detail leaked into bridge event: {debug}"
                );
            }
            let trace = trace_log.lock().unwrap().clone();
            for line in &trace {
                assert!(
                    !line.contains("dummy detail"),
                    "raw daemon detail leaked into bridge trace: {line}"
                );
            }
            assert!(
                trace
                    .iter()
                    .any(|line| line.contains(BRIDGE_TRANSPORT_DISABLED_CODE)),
                "sanitized code should still be trace-visible: {trace:?}"
            );

            drop(ev_tx);
            drop(cmd_tx);
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut session).await;
        });
    }

    #[test]
    fn add_account_phrase_is_only_forwarded_to_store_account_rpc() {
        test_runtime().block_on(async {
            let (emit, ui_rx) = test_emitter();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (fake, calls, _, _started, _gate) = FakeClient::new(ev_rx, false);
            let phrase = "dummy recovery phrase that must never be recorded";

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(500));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::AddAccount(SecretMnemonic::new(phrase.to_owned())),
                })
                .unwrap();

            let mut received = Vec::new();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received.iter().any(|event| {
                    matches!(
                        event,
                        BridgeEvent::CommandResult {
                            id: 1,
                            result: Ok(_),
                            ..
                        }
                    )
                })
            })
            .await;

            // Only the RPC method name is recorded in the test seam: no trace,
            // event, label or result may contain the phrase.
            let calls = calls.lock().unwrap().clone();
            assert_eq!(calls, vec!["store_account".to_owned()]);
            for call in &calls {
                assert!(!call.contains("dummy"));
            }
            for event in &received {
                let debug = format!("{event:?}");
                assert!(
                    !debug.contains("dummy"),
                    "recovery phrase leaked into bridge event: {debug}"
                );
            }
            assert_eq!(
                Command::AddAccount(SecretMnemonic::new(phrase.to_owned())).label(),
                "Add account"
            );

            drop(ev_tx);
            drop(cmd_tx);
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut session).await;
        });
    }

    #[test]
    fn raw_store_account_error_is_sanitized_before_trace_and_events() {
        test_runtime().block_on(async {
            let (emit, ui_rx, trace_log) = test_emitter_with_trace_log();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, _calls, _block, _started, _gate) = FakeClient::new(ev_rx, false);
            let phrase = "dummy secret phrase in synthetic store error";
            fake.store_account_error = Some(format!("raw store_account error: {phrase}"));

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(500));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::AddAccount(SecretMnemonic::new(phrase.to_owned())),
                })
                .unwrap();

            let mut received = Vec::new();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received.iter().any(|event| {
                    matches!(
                        event,
                        BridgeEvent::CommandResult {
                            id: 1,
                            result: Err(_),
                            ..
                        }
                    )
                })
            })
            .await;

            let result = received
                .iter()
                .find_map(|event| match event {
                    BridgeEvent::CommandResult {
                        id: 1,
                        result: Err(err),
                        ..
                    } => Some(err),
                    _ => None,
                })
                .expect("sanitized error result");
            assert_eq!(result, ACCOUNT_RPC_FAILED_CODE);
            assert!(!result.contains(phrase));
            for event in &received {
                let debug = format!("{event:?}");
                assert!(
                    !debug.contains(phrase),
                    "raw phrase leaked into bridge event: {debug}"
                );
            }
            let trace = trace_log.lock().unwrap().clone();
            assert!(
                trace
                    .iter()
                    .any(|line| line.contains(ACCOUNT_RPC_FAILED_CODE)),
                "sanitized failure should still be traceable: {trace:?}"
            );
            for line in &trace {
                assert!(
                    !line.contains(phrase),
                    "raw phrase leaked into bridge trace: {line}"
                );
            }

            drop(ev_tx);
            drop(cmd_tx);
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut session).await;
        });
    }

    #[test]
    fn known_store_account_error_code_passes_through_bridge() {
        test_runtime().block_on(async {
            let (emit, ui_rx, trace_log) = test_emitter_with_trace_log();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, _calls, _block, _started, _gate) = FakeClient::new(ev_rx, false);
            fake.store_account_error = Some("account-invalid-mnemonic".to_owned());
            let phrase = "dummy invalid phrase that must not leak";

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(500));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::AddAccount(SecretMnemonic::new(phrase.to_owned())),
                })
                .unwrap();

            let mut received = Vec::new();
            drive_until(&mut session, || {
                received.extend(ui_rx.try_iter());
                received.iter().any(|event| {
                    matches!(
                        event,
                        BridgeEvent::CommandResult {
                            id: 1,
                            result: Err(_),
                            ..
                        }
                    )
                })
            })
            .await;

            let result = received
                .iter()
                .find_map(|event| match event {
                    BridgeEvent::CommandResult {
                        id: 1,
                        result: Err(err),
                        ..
                    } => Some(err),
                    _ => None,
                })
                .expect("daemon account error result");
            assert_eq!(result, "account-invalid-mnemonic");
            assert_ne!(result, ACCOUNT_RPC_FAILED_CODE);
            for event in &received {
                let debug = format!("{event:?}");
                assert!(
                    !debug.contains(phrase),
                    "recovery phrase leaked into bridge event: {debug}"
                );
            }
            let trace = trace_log.lock().unwrap().clone();
            assert!(
                trace
                    .iter()
                    .any(|line| line.contains("account-invalid-mnemonic")),
                "known daemon account code should be traceable: {trace:?}"
            );
            for line in &trace {
                assert!(
                    !line.contains(phrase),
                    "recovery phrase leaked into bridge trace: {line}"
                );
            }

            drop(ev_tx);
            drop(cmd_tx);
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut session).await;
        });
    }

    #[test]
    fn add_account_timeout_tears_down_session_without_leaking_phrase() {
        test_runtime().block_on(async {
            let (emit, ui_rx, trace_log) = test_emitter_with_trace_log();
            let (cmd_tx, mut cmd_rx) = unbounded_channel();
            let (_ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let (mut fake, calls, _block, _started, _gate) = FakeClient::new(ev_rx, false);
            fake.store_account_hang = true;
            let phrase = "dummy phrase held across add-account timeout";

            let session = run_session(&emit, &mut cmd_rx, fake, Duration::from_millis(50));
            tokio::pin!(session);
            cmd_tx
                .send(Outgoing {
                    id: 1,
                    command: Command::AddAccount(SecretMnemonic::new(phrase.to_owned())),
                })
                .unwrap();

            let end = tokio::time::timeout(Duration::from_secs(2), &mut session)
                .await
                .expect("hung add-account RPC must time out");
            assert_eq!(end, SessionEnd::Reconnect);
            assert!(
                calls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|call| call == "store_account_cancelled"),
                "timeout cancellation must drop the pending store_account future (and its zeroizing request)"
            );

            let events: Vec<BridgeEvent> = ui_rx.try_iter().collect();
            let mut saw_timeout = false;
            for event in &events {
                if let BridgeEvent::CommandResult {
                    id: 1,
                    result: Err(err),
                    ..
                } = event
                {
                    assert_eq!(err, REQUEST_TIMEOUT_CODE);
                    saw_timeout = true;
                }
                let debug = format!("{event:?}");
                assert!(
                    !debug.contains(phrase),
                    "raw phrase leaked into timeout event: {debug}"
                );
            }
            assert!(saw_timeout, "timeout must report a command result");
            let trace = trace_log.lock().unwrap().clone();
            assert!(
                trace
                    .iter()
                    .any(|line| line.contains("add account timed out")),
                "timeout should be trace-visible: {trace:?}"
            );
            for line in &trace {
                assert!(
                    !line.contains(phrase),
                    "raw phrase leaked into timeout trace: {line}"
                );
            }
        });
    }

    #[test]
    fn secret_mnemonic_and_command_debug_are_redacted() {
        let phrase = "dummy secret words for debug redaction";
        let secret = SecretMnemonic::new(phrase.to_owned());
        let debug = format!("{secret:?}");
        assert!(!debug.contains("dummy"));
        assert!(debug.contains("redacted"));
        let command = Command::AddAccount(secret);
        let command_debug = format!("{command:?}");
        assert!(!command_debug.contains("dummy"));
        assert!(command_debug.contains("redacted"));
    }

    #[test]
    fn account_error_sanitizer_passes_closed_set_and_remaps_unknown() {
        for code in ACCOUNT_PASSTHROUGH_ERROR_CODES {
            assert_eq!(sanitize_account_error_code(code), *code);
        }
        assert_eq!(
            sanitize_account_error_code("raw store_account error: dummy phrase"),
            ACCOUNT_RPC_FAILED_CODE
        );
        assert_eq!(
            sanitize_account_error_code("Invalid mnemonic: dummy phrase"),
            ACCOUNT_RPC_FAILED_CODE
        );
    }

    #[test]
    fn account_error_codes_never_echo_daemon_details() {
        let secret_detail = "dummy phrase alpha beta";
        let error = AccountCommandError::InvalidMnemonic(secret_detail.to_owned());
        let code = account_error_code(&error);
        assert_eq!(code, "account-invalid-mnemonic");
        assert!(!code.contains("dummy"));

        let invalid_secret = AccountCommandError::InvalidSecret(secret_detail.to_owned());
        assert_eq!(
            account_error_code(&invalid_secret),
            "account-invalid-secret"
        );
        assert_eq!(
            account_error_code(&AccountCommandError::ExistingAccount),
            "existing-account"
        );
        assert_eq!(
            account_error_code(&AccountCommandError::Internal(secret_detail.to_owned())),
            "account-error"
        );
        assert!(
            !account_error_code(&AccountCommandError::Internal(secret_detail.to_owned()))
                .contains("dummy")
        );
    }
}
