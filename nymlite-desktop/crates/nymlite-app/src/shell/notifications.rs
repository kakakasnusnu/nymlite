//! Tray balloon notifications for tunnel lifecycle changes.
//!
//! The Windows shell parent has no notification UI of its own; we use the
//! tray icon's balloon/toast API (`Shell_NotifyIconW` with `NIF_INFO`) from
//! `tray.rs`. This module holds the pure state-to-message mapping so wording
//! and transition rules are unit-tested without raising real toasts.

use nym_vpn_lib_types::TunnelState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelPhase {
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
    Offline,
    Error,
}

impl TunnelPhase {
    pub fn from_tunnel(tunnel: Option<&TunnelState>) -> Option<Self> {
        tunnel.map(|state| match state {
            TunnelState::Disconnected => Self::Disconnected,
            TunnelState::Connecting { .. } => Self::Connecting,
            TunnelState::Connected { .. } => Self::Connected,
            TunnelState::Disconnecting { .. } => Self::Disconnecting,
            TunnelState::Offline { .. } => Self::Offline,
            TunnelState::Error(_) => Self::Error,
        })
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Connected | Self::Connecting | Self::Disconnecting | Self::Offline | Self::Error
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalloonKind {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Balloon {
    pub title: String,
    pub body: String,
    pub kind: BalloonKind,
}

impl Balloon {
    pub fn info(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            kind: BalloonKind::Info,
        }
    }

    pub fn warning(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            kind: BalloonKind::Warning,
        }
    }

    pub fn error(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            kind: BalloonKind::Error,
        }
    }
}

fn compact_detail(detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        return "Open NymLite for details.".to_owned();
    }
    crate::shell::tray::truncate_utf16_with_suffix(detail, 180, "...")
}

/// Maps a phase transition to an optional notification.
///
/// Rules mirror the legacy tray state semantics:
/// - first observed state (no previous phase) is silent;
/// - connecting/disconnecting are transient and silent;
/// - reaching `Connected` notifies;
/// - entering `Disconnected` from an active/error state notifies once;
/// - entering `Error` notifies with the user-facing failure detail;
/// - going offline notifies once with a reconnect/offline message.
pub fn transition_balloon(
    previous: Option<TunnelPhase>,
    next: TunnelPhase,
    status_detail: &str,
) -> Option<Balloon> {
    let previous = previous?;
    if previous == next {
        return None;
    }
    match next {
        TunnelPhase::Connected => Some(Balloon::info("NymLite connected", "Tunnel active.")),
        TunnelPhase::Disconnected => previous
            .is_active()
            .then(|| Balloon::info("NymLite disconnected", "The tunnel is disconnected.")),
        TunnelPhase::Error => Some(Balloon::error(
            "NymLite connection failed",
            compact_detail(status_detail),
        )),
        TunnelPhase::Offline => Some(Balloon::warning(
            "NymLite offline",
            "The network connection was lost. NymLite will reconnect when it returns.",
        )),
        TunnelPhase::Connecting | TunnelPhase::Disconnecting => None,
    }
}

/// One-time hint shown when the close button first hides the window to tray.
pub fn tray_hint_balloon() -> Balloon {
    Balloon::info(
        "NymLite is still running",
        "Close hid the window to the system tray. Click the tray icon to open it again, or right-click for Quit.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nym_vpn_lib_types::{ActionAfterDisconnect, ErrorStateReason};

    fn tunnel(state: TunnelState) -> TunnelState {
        state
    }

    #[test]
    fn phase_mapping_and_first_state_is_silent() {
        assert_eq!(TunnelPhase::from_tunnel(None), None);
        assert_eq!(
            TunnelPhase::from_tunnel(Some(&TunnelState::Disconnected)),
            Some(TunnelPhase::Disconnected)
        );
        assert_eq!(
            TunnelPhase::from_tunnel(Some(&TunnelState::Offline { reconnect: true })),
            Some(TunnelPhase::Offline)
        );
        assert_eq!(
            TunnelPhase::from_tunnel(Some(&TunnelState::Error(ErrorStateReason::TunnelProvider))),
            Some(TunnelPhase::Error)
        );
        assert_eq!(transition_balloon(None, TunnelPhase::Connected, ""), None);
    }

    #[test]
    fn connect_and_disconnect_notify_once() {
        let connected =
            transition_balloon(Some(TunnelPhase::Connecting), TunnelPhase::Connected, "")
                .expect("connected toast");
        assert_eq!(connected.title, "NymLite connected");
        assert_eq!(connected.kind, BalloonKind::Info);

        assert_eq!(
            transition_balloon(Some(TunnelPhase::Connected), TunnelPhase::Connecting, ""),
            None
        );
        assert_eq!(
            transition_balloon(Some(TunnelPhase::Connected), TunnelPhase::Disconnecting, ""),
            None
        );

        let disconnected = transition_balloon(
            Some(TunnelPhase::Disconnecting),
            TunnelPhase::Disconnected,
            "",
        )
        .expect("disconnect toast");
        assert_eq!(disconnected.title, "NymLite disconnected");
        assert_eq!(disconnected.kind, BalloonKind::Info);

        // Already disconnected: no repeated toast.
        assert_eq!(
            transition_balloon(
                Some(TunnelPhase::Disconnected),
                TunnelPhase::Disconnected,
                ""
            ),
            None
        );
        // Cancelling a connection attempt also reports the resulting
        // disconnected state once.
        assert!(
            transition_balloon(Some(TunnelPhase::Connecting), TunnelPhase::Disconnected, "")
                .is_some()
        );
        // A disconnected transition first observed with no prior phase is
        // handled by the `None` case above.
    }

    #[test]
    fn failure_and_offline_use_warning_or_error_flags() {
        let failed = transition_balloon(
            Some(TunnelPhase::Connecting),
            TunnelPhase::Error,
            "Could not configure DNS.",
        )
        .expect("error toast");
        assert_eq!(failed.title, "NymLite connection failed");
        assert_eq!(failed.body, "Could not configure DNS.");
        assert_eq!(failed.kind, BalloonKind::Error);

        let offline = transition_balloon(Some(TunnelPhase::Connected), TunnelPhase::Offline, "")
            .expect("offline toast");
        assert_eq!(offline.kind, BalloonKind::Warning);
        assert!(offline.body.contains("network connection was lost"));

        // Repeated offline states are quiet.
        assert_eq!(
            transition_balloon(Some(TunnelPhase::Offline), TunnelPhase::Offline, ""),
            None
        );

        // Empty details still show a safe generic hint.
        let empty =
            transition_balloon(Some(TunnelPhase::Connecting), TunnelPhase::Error, " ").unwrap();
        assert!(empty.body.contains("Open NymLite"));
        // Long detail bodies truncate by UTF-16 units without splitting a
        // surrogate pair (each emoji is two UTF-16 code units).
        let long = transition_balloon(
            Some(TunnelPhase::Connecting),
            TunnelPhase::Error,
            &"😀".repeat(200),
        )
        .unwrap();
        assert!(long.body.encode_utf16().count() <= 180);
        assert!(long.body.ends_with("..."));
        assert!(String::from_utf16(&long.body.encode_utf16().collect::<Vec<_>>()).is_ok());
    }

    #[test]
    fn tunnel_enum_variants_cover_phase_mapping() {
        let disconnecting = tunnel(TunnelState::Disconnecting {
            after_disconnect: ActionAfterDisconnect::Nothing,
        });
        assert_eq!(
            TunnelPhase::from_tunnel(Some(&disconnecting)),
            Some(TunnelPhase::Disconnecting)
        );
        assert!(TunnelPhase::Connected.is_active());
        assert!(TunnelPhase::Offline.is_active());
        assert!(TunnelPhase::Error.is_active());
        assert!(TunnelPhase::Connecting.is_active());
        assert!(TunnelPhase::Disconnecting.is_active());
        assert!(!TunnelPhase::Disconnected.is_active());
    }

    #[test]
    fn close_hint_text_mentions_tray_and_quit() {
        let hint = tray_hint_balloon();
        assert_eq!(hint.kind, BalloonKind::Info);
        assert!(hint.body.contains("system tray"));
        assert!(hint.body.contains("Quit"));
    }
}
