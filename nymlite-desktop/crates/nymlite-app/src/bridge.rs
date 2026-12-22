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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use nym_vpn_lib_types::{
    AccountControllerState, BridgeMode, EntryPoint, ExitPoint, Gateway, GatewayType,
    GetRecentGatewaysParams, ListGatewaysOptions, RecentGateways, TunnelEvent, TunnelState,
    TunnelType, VpnServiceConfig, VpnServiceInfo,
};
use nym_vpn_proto::rpc_client::{Error as RpcError, RpcClient};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_stream::StreamExt;

/// Delay between daemon connection attempts and after an event stream ends.
/// Matches `VPND_RETRY_INTERVAL` in the legacy backend.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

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

struct Outgoing {
    id: RequestId,
    command: Command,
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
        let (tx, rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let retry = Arc::new(Notify::new());
        let wake_retry = Arc::clone(&retry);

        let spawned = std::thread::Builder::new()
            .name("nym-vpnd-bridge".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(supervise(ctx, tx, cmd_rx, wake_retry, trace)),
                    Err(err) => eprintln!("[bridge] failed to start Tokio runtime: {err}"),
                }
            });
        if let Err(err) = spawned {
            eprintln!("[bridge] failed to spawn bridge thread: {err}");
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

/// Sends events to the UI and wakes it up to render them.
struct Emitter {
    tx: Sender<BridgeEvent>,
    ctx: egui::Context,
    trace: bool,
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
        if self.trace {
            println!("[bridge] {args}");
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
    let emit = Emitter { tx, ctx, trace };

    loop {
        if !run_session(&emit, &mut commands).await {
            return;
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

/// One daemon connection: connect, fetch the snapshot, then multiplex the
/// daemon event stream with UI commands. Returns `false` when the UI is gone.
async fn run_session(emit: &Emitter, commands: &mut UnboundedReceiver<Outgoing>) -> bool {
    let mut client = match RpcClient::new().await {
        Ok(client) => client,
        Err(RpcError::AuthenticationRequired) => {
            emit.trace(format_args!("pipe refused the connection"));
            return emit.send(BridgeEvent::Daemon(DaemonState::AuthDenied));
        }
        Err(err) => {
            emit.trace(format_args!("connect failed: {err}"));
            return emit.send(BridgeEvent::Daemon(DaemonState::Down(err.to_string())));
        }
    };
    emit.trace(format_args!("connected to the daemon pipe"));

    // Snapshot first, exactly like the legacy `vpnd` spy loop.
    let info = match client.get_info().await {
        Ok(info) => info,
        Err(err) => {
            emit.trace(format_args!("get_info failed: {err}"));
            return emit.send(BridgeEvent::Daemon(DaemonState::Down(err.to_string())));
        }
    };
    emit.trace(format_args!(
        "daemon info: v{} · {} · git {}",
        info.version, info.nym_network.network_name, info.git_commit
    ));
    if !emit.send(BridgeEvent::Daemon(daemon_state(info))) {
        return false;
    }

    match client.get_config().await {
        Ok(config) => {
            emit.trace(format_args!("config received"));
            if !emit.send(BridgeEvent::Config(Box::new(config))) {
                return false;
            }
        }
        Err(err) => emit.trace(format_args!("get_config failed: {err}")),
    }

    match client.get_tunnel_state().await {
        Ok(state) => {
            emit.trace(format_args!("tunnel state: {state}"));
            if !emit.send(BridgeEvent::TunnelState(state)) {
                return false;
            }
        }
        Err(err) => emit.trace(format_args!("get_tunnel_state failed: {err}")),
    }

    match client.get_account_state().await {
        Ok(state) => {
            emit.trace(format_args!("account state: {state:?}"));
            if !emit.send(BridgeEvent::AccountState(state)) {
                return false;
            }
        }
        Err(err) => emit.trace(format_args!("get_account_state failed: {err}")),
    }

    let mut events = match client.listen_to_events().await {
        Ok(events) => events,
        Err(err) => {
            emit.trace(format_args!("listen_to_events failed: {err}"));
            return emit.send(BridgeEvent::Daemon(DaemonState::Down(err.to_string())));
        }
    };
    emit.trace(format_args!("listening for tunnel events"));

    loop {
        tokio::select! {
            item = events.next() => {
                let Some(item) = item else { break };
                match item {
                    Ok(event) => {
                        emit.trace(format_args!("event: {event}"));
                        let keep_going = match event {
                            TunnelEvent::NewState(state) => emit.send(BridgeEvent::TunnelState(state)),
                            TunnelEvent::AccountState(state) => emit.send(BridgeEvent::AccountState(state)),
                            TunnelEvent::ConfigChanged(config) => emit.send(BridgeEvent::Config(config)),
                            // Not surfaced by the shell yet, but keep the stream flowing.
                            TunnelEvent::MixnetState(_)
                            | TunnelEvent::DiagnosticsSuggested(_)
                            | TunnelEvent::ConflictDetected(_)
                            | TunnelEvent::Pairing(_)
                            | TunnelEvent::ApiRoutesChanged(_) => true,
                        };
                        if !keep_going {
                            return false;
                        }
                    }
                    Err(err) => emit.trace(format_args!("event stream error: {err}")),
                }
            }
            outgoing = commands.recv() => {
                let Some(outgoing) = outgoing else { return false };
                let id = outgoing.id;
                let command = outgoing.command.label();
                emit.trace(format_args!("command #{id} {command}"));
                let result = execute_command(&mut client, outgoing.command).await;
                match &result {
                    Ok(_) => emit.trace(format_args!("command #{id} {command} ok")),
                    Err(err) => emit.trace(format_args!("command #{id} {command} failed: {err}")),
                }
                if !emit.send(BridgeEvent::CommandResult { id, command, result }) {
                    return false;
                }
            }
        }
    }

    emit.trace(format_args!("event stream ended"));
    emit.send(BridgeEvent::Daemon(DaemonState::Down(
        "daemon event stream ended".to_owned(),
    )))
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

async fn execute_command(
    client: &mut RpcClient,
    command: Command,
) -> Result<CommandOutput, String> {
    match command {
        Command::Connect => client
            .connect_tunnel()
            .await
            .map(|_| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::Disconnect => client
            .disconnect_tunnel()
            .await
            .map(|_| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetMode(mode) => client
            .set_enable_two_hop(mode == TunnelType::Wireguard)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetEntryPoint(point) => client
            .set_entry_point(point)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetExitPoint(point) => client
            .set_exit_point(point)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetExitClass(class) => {
            let result = match class {
                ExitClass::Any => {
                    async {
                        client
                            .set_residential_exit(false)
                            .await
                            .map_err(rpc_error)?;
                        client.set_datacenter_exit(false).await.map_err(rpc_error)
                    }
                    .await
                }
                ExitClass::Residential => {
                    async {
                        client.set_datacenter_exit(false).await.map_err(rpc_error)?;
                        client.set_residential_exit(true).await.map_err(rpc_error)
                    }
                    .await
                }
                ExitClass::Datacenter => {
                    async {
                        client
                            .set_residential_exit(false)
                            .await
                            .map_err(rpc_error)?;
                        client.set_datacenter_exit(true).await.map_err(rpc_error)
                    }
                    .await
                }
            };
            result.map(|()| CommandOutput::Unit)
        }
        Command::SetAllowLan(enabled) => client
            .set_allow_lan(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetDisableIpv6(enabled) => client
            .set_disable_ipv6(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetEnableAdBlocking(enabled) => client
            .set_enable_ad_blocking(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetEnableConflictDetection(enabled) => client
            .set_enable_conflict_detection(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetBridgeMode(mode) => client
            .set_bridge_mode(mode)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetLockdownMode(enabled) => client
            .set_lockdown_mode(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::SetAutoConnect(enabled) => client
            .set_auto_connect(enabled)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
        Command::ListGateways(gw_type) => client
            .list_gateways(ListGatewaysOptions {
                gw_type,
                user_agent: None,
            })
            .await
            .map(|gateways| CommandOutput::Gateways { gw_type, gateways })
            .map_err(rpc_error),
        Command::GetRecentGateways(tunnel_type) => client
            .get_recent_gateways(GetRecentGatewaysParams { tunnel_type })
            .await
            .map(|recent| CommandOutput::RecentGateways {
                tunnel_type,
                recent,
            })
            .map_err(rpc_error),
        Command::RefreshAccount => client
            .refresh_account_state(true)
            .await
            .map(|()| CommandOutput::Unit)
            .map_err(rpc_error),
    }
}

/// Classifies a freshly fetched info response against the daemon version
/// requirement from `vpnd_compat.toml`.
fn daemon_state(info: VpnServiceInfo) -> DaemonState {
    let info = DaemonInfo::from(info);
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
mod tests {
    use super::*;

    fn test_bridge() -> (Bridge, UnboundedReceiver<Outgoing>) {
        let (_event_tx, event_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = unbounded_channel();
        (
            Bridge {
                rx: event_rx,
                cmd_tx,
                retry: Arc::new(Notify::new()),
                next_id: AtomicU64::new(1),
            },
            cmd_rx,
        )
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
}
