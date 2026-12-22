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
//! This mirrors the legacy Tauri backend's `vpnd` spy loop
//! (`nym-vpn-app/src-tauri/src/main.rs`, `vpnd/client.rs`).

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use nym_vpn_lib_types::{
    AccountControllerState, TunnelEvent, TunnelState, VpnServiceConfig, VpnServiceInfo,
};
use nym_vpn_proto::rpc_client::{Error as RpcError, RpcClient};
use tokio::sync::Notify;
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

/// What the bridge thread sends to the UI thread.
#[derive(Debug)]
pub enum BridgeEvent {
    Daemon(DaemonState),
    Config(Box<VpnServiceConfig>),
    TunnelState(TunnelState),
    AccountState(AccountControllerState),
}

/// Handle to the bridge thread.
pub struct Bridge {
    rx: Receiver<BridgeEvent>,
    retry: Arc<Notify>,
}

impl Bridge {
    /// Starts the bridge thread; events are drained from the returned handle
    /// on the UI thread. `trace` prints bridge activity to stdout.
    pub fn spawn(ctx: egui::Context, trace: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let retry = Arc::new(Notify::new());
        let wake_retry = Arc::clone(&retry);

        let spawned = std::thread::Builder::new()
            .name("nym-vpnd-bridge".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(supervise(ctx, tx, wake_retry, trace)),
                    Err(err) => eprintln!("[bridge] failed to start Tokio runtime: {err}"),
                }
            });
        if let Err(err) = spawned {
            eprintln!("[bridge] failed to spawn bridge thread: {err}");
        }

        Self { rx, retry }
    }

    /// Everything the daemon has reported since the previous frame.
    pub fn events(&self) -> impl Iterator<Item = BridgeEvent> + '_ {
        self.rx.try_iter()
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

async fn supervise(ctx: egui::Context, tx: Sender<BridgeEvent>, retry: Arc<Notify>, trace: bool) {
    let emit = Emitter { tx, ctx, trace };

    loop {
        if !run_session(&emit).await {
            return;
        }

        // The session failed or the daemon went away: wait before reconnecting
        // unless the user explicitly asked for a retry.
        tokio::select! {
            _ = tokio::time::sleep(RETRY_INTERVAL) => {}
            _ = retry.notified() => {}
        }
    }
}

/// One daemon connection: connect, fetch the snapshot, follow events until
/// the stream ends or the UI is gone. Returns `false` when the UI is gone.
async fn run_session(emit: &Emitter) -> bool {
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

    while let Some(item) = events.next().await {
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

    emit.trace(format_args!("event stream ended"));
    emit.send(BridgeEvent::Daemon(DaemonState::Down(
        "daemon event stream ended".to_owned(),
    )))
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
