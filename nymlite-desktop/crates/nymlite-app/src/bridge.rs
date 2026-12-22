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
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use nym_vpn_lib_types::{
    AccountCommandError, AccountControllerState, BridgeMode, EntryPoint, ExitPoint, Gateway,
    GatewayType, GetRecentGatewaysParams, ListGatewaysOptions, ParsedAccountLinks, RecentGateways,
    TunnelEvent, TunnelState, TunnelType, VpnAccountSummary, VpnServiceConfig, VpnServiceInfo,
    ZeroizingStoreAccountRequest,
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
}

/// Successful command payloads.
#[derive(Debug)]
pub enum CommandOutput {
    Unit,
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
    Retry,
    Shutdown,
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
    match RpcClient::new().await {
        Ok(client) => {
            emit.trace(format_args!("connected to the daemon pipe"));
            ConnectOutcome::Connected(client)
        }
        Err(RpcError::AuthenticationRequired) => {
            emit.trace(format_args!("pipe refused the connection"));
            if emit.send(BridgeEvent::Daemon(DaemonState::AuthDenied)) {
                ConnectOutcome::Retry
            } else {
                ConnectOutcome::Shutdown
            }
        }
        Err(err) => {
            emit.trace(format_args!("connect failed: {err}"));
            if emit.send(BridgeEvent::Daemon(DaemonState::Down(err.to_string()))) {
                ConnectOutcome::Retry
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

    loop {
        match connect_client(&emit).await {
            ConnectOutcome::Connected(client) => {
                match run_session(&emit, &mut commands, client, RPC_TIMEOUT).await {
                    SessionEnd::Shutdown => return,
                    SessionEnd::Reconnect => {}
                }
            }
            ConnectOutcome::Shutdown => return,
            ConnectOutcome::Retry => {}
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
    match command {
        Command::Connect => rpc_timeout(timeout, "connect", client.connect_tunnel())
            .await
            .map(|()| CommandOutput::Unit),
        Command::Disconnect => rpc_timeout(timeout, "disconnect", client.disconnect_tunnel())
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
            match class {
                ExitClass::Any => {
                    rpc_timeout(
                        timeout,
                        "set residential exit",
                        client.set_residential_exit(false),
                    )
                    .await?;
                    rpc_timeout(
                        timeout,
                        "set datacenter exit",
                        client.set_datacenter_exit(false),
                    )
                    .await?;
                }
                ExitClass::Residential => {
                    rpc_timeout(
                        timeout,
                        "set datacenter exit",
                        client.set_datacenter_exit(false),
                    )
                    .await?;
                    rpc_timeout(
                        timeout,
                        "set residential exit",
                        client.set_residential_exit(true),
                    )
                    .await?;
                }
                ExitClass::Datacenter => {
                    rpc_timeout(
                        timeout,
                        "set residential exit",
                        client.set_residential_exit(false),
                    )
                    .await?;
                    rpc_timeout(
                        timeout,
                        "set datacenter exit",
                        client.set_datacenter_exit(true),
                    )
                    .await?;
                }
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
/// requirement from `vpnd_compat.toml`.
fn daemon_state(info: DaemonInfo) -> DaemonState {
    let Some(requirement) = VPND_COMPAT_REQ else {
        return DaemonState::Ok(info);
    };
    let Ok(req) = semver::VersionReq::parse(requirement) else {
        return DaemonState::Ok(info);
    };
    let Ok(version) = semver::Version::parse(&info.version) else {
        return DaemonState::Ok(info);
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
            Ok(())
        }

        async fn set_datacenter_exit(&mut self, _enable: bool) -> Result<(), String> {
            self.record("set_datacenter_exit").await;
            Ok(())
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
            assert_eq!(
                &*calls.lock().unwrap(),
                &[
                    "set_residential_exit",
                    "set_datacenter_exit",
                    "set_exit_point"
                ]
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
                    "set_residential_exit",
                    "set_datacenter_exit",
                ]
            );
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
