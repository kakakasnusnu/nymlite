//! Top-bar daemon/tunnel status.
//!
//! Ported from the legacy frontend (`nym-vpn-app/src/App.tsx` `statusInfo`
//! and `src/lib/errors.ts` `describeTunnelError`) so the wording and the
//! pulse/tone rules stay identical.

use nym_vpn_lib_types::{ActionAfterDisconnect, ErrorStateReason, TunnelState};

use crate::bridge::DaemonState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Tunnel inactive / not connected: shown gray, not green, so a dropped
    /// tunnel can never read as "still connected".
    Neutral,
    Ok,
    Warn,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInfo {
    pub tone: Tone,
    pub pulse: bool,
    pub label: &'static str,
    pub detail: String,
}

impl StatusInfo {
    /// Tooltip text: `{label} — {detail}`, as on the legacy top bar.
    pub fn tooltip(&self) -> String {
        format!("{} — {}", self.label, self.detail)
    }
}

/// Derives the live status from daemon reachability first, then the latest
/// tunnel state. `tunnel_error` overrides the tunnel's error reason with the
/// last command failure, as the legacy store did.
pub fn status_info(
    daemon: Option<&DaemonState>,
    tunnel: Option<&TunnelState>,
    tunnel_error: Option<&str>,
) -> StatusInfo {
    let Some(daemon) = daemon else {
        return StatusInfo {
            tone: Tone::Warn,
            pulse: true,
            label: "Starting…",
            detail: "Checking service".to_owned(),
        };
    };

    match daemon {
        DaemonState::Down(_) => {
            return StatusInfo {
                tone: Tone::Err,
                pulse: false,
                label: "Service offline",
                detail: "nym-vpnd is not reachable".to_owned(),
            };
        }
        DaemonState::AuthDenied => {
            return StatusInfo {
                tone: Tone::Err,
                pulse: false,
                label: "Service refused",
                detail: "Authentication denied".to_owned(),
            };
        }
        DaemonState::NonCompat { info, requirement } => {
            return StatusInfo {
                tone: Tone::Warn,
                pulse: false,
                label: "Version mismatch",
                detail: format!("Daemon {} needs {requirement}", info.version),
            };
        }
        DaemonState::Ok(_) => {}
    }

    let service_detail = match daemon {
        DaemonState::Ok(info) => format!("daemon v{} · {}", info.version, info.network),
        _ => "daemon reachable".to_owned(),
    };

    if let Some(tunnel) = tunnel {
        match tunnel {
            TunnelState::Disconnected => {}
            TunnelState::Connected { .. } => {
                return StatusInfo {
                    tone: Tone::Ok,
                    pulse: false,
                    label: "Connected",
                    detail: format!("Tunnel active · {service_detail}"),
                };
            }
            TunnelState::Connecting { retry_attempt, .. } => {
                let attempt = *retry_attempt;
                return StatusInfo {
                    tone: Tone::Warn,
                    pulse: true,
                    label: if attempt > 0 {
                        "Reconnecting…"
                    } else {
                        "Connecting…"
                    },
                    detail: if attempt > 0 {
                        format!("Retry attempt {attempt} · {service_detail}")
                    } else {
                        format!("Establishing the tunnel · {service_detail}")
                    },
                };
            }
            TunnelState::Disconnecting { after_disconnect } => {
                return match after_disconnect {
                    ActionAfterDisconnect::Reconnect => StatusInfo {
                        tone: Tone::Warn,
                        pulse: true,
                        label: "Reconnecting…",
                        detail: format!("Reconnecting the tunnel · {service_detail}"),
                    },
                    ActionAfterDisconnect::Offline => StatusInfo {
                        tone: Tone::Warn,
                        pulse: true,
                        label: "Reconnecting…",
                        detail: format!("Network lost, rejoining · {service_detail}"),
                    },
                    ActionAfterDisconnect::Nothing | ActionAfterDisconnect::Error => StatusInfo {
                        tone: Tone::Warn,
                        pulse: true,
                        label: "Disconnecting…",
                        detail: format!("Closing the tunnel · {service_detail}"),
                    },
                };
            }
            TunnelState::Offline { reconnect } => {
                return StatusInfo {
                    tone: Tone::Warn,
                    pulse: *reconnect,
                    label: if *reconnect {
                        "Reconnecting…"
                    } else {
                        "Offline"
                    },
                    detail: format!(
                        "{} · {service_detail}",
                        if *reconnect {
                            "Waiting for the network to come back"
                        } else {
                            "No network connection"
                        }
                    ),
                };
            }
            TunnelState::Error(reason) => {
                let text = match tunnel_error {
                    Some(text) => text.to_owned(),
                    None => describe_tunnel_error(reason),
                };
                return StatusInfo {
                    tone: Tone::Err,
                    pulse: false,
                    label: "Connection failed",
                    detail: format!("{text} · {service_detail}"),
                };
            }
        }
    }

    // No live tunnel (Disconnected, or state not yet known): say so plainly
    // in neutral gray. The legacy "Service connected" fallback (green) read
    // as "still connected" after a drop, hiding the disconnect.
    StatusInfo {
        tone: Tone::Neutral,
        pulse: false,
        label: "Disconnected",
        detail: service_detail,
    }
}

/// Human-friendly text for a tunnel error reason; the same mapping as
/// `TUNNEL_ERRORS` / `describeTunnelError` in the legacy frontend.
pub fn describe_tunnel_error(reason: &ErrorStateReason) -> String {
    let message = match reason {
        ErrorStateReason::SetFirewallPolicy => "Could not apply the firewall rules.",
        ErrorStateReason::SetDns => "Could not configure DNS.",
        ErrorStateReason::SetRouting => "Could not configure routing.",
        ErrorStateReason::SameEntryAndExitGateway => "The entry and exit gateways are the same.",
        ErrorStateReason::PerformantEntryGatewayUnavailable => {
            "No entry gateway with enough performance is available."
        }
        ErrorStateReason::PerformantExitGatewayUnavailable => {
            "No exit gateway with enough performance is available."
        }
        ErrorStateReason::InvalidEntryGatewayIdentity => "The selected entry gateway is not valid.",
        ErrorStateReason::InvalidExitGatewayIdentity => "The selected exit gateway is not valid.",
        ErrorStateReason::EntryGatewayHasNoBridge => "The selected entry gateway has no bridge.",
        ErrorStateReason::InvalidEntryGatewayCountry => {
            "No entry gateway is available in that country."
        }
        ErrorStateReason::InvalidExitGatewayCountry => {
            "No exit gateway is available in that country."
        }
        ErrorStateReason::MaxDevicesReached => "This account has reached its device limit.",
        ErrorStateReason::BandwidthExceeded => "This account has used all of its bandwidth.",
        ErrorStateReason::InactiveSubscription => "This account has no active plan.",
        ErrorStateReason::DeviceLoggedOut => "This device was logged out of the account.",
        ErrorStateReason::Ipv6Unavailable => "IPv6 is not available on this network.",
        ErrorStateReason::TunDevice => "Could not create the tunnel device.",
        ErrorStateReason::TunnelProvider => "The tunnel provider failed to start.",
        ErrorStateReason::InactiveAccount => "This account is not active.",
        ErrorStateReason::CredentialWastedOnEntryGateway => {
            "A credential was used up on the entry gateway. Retrying may help."
        }
        ErrorStateReason::CredentialWastedOnExitGateway => {
            "A credential was used up on the exit gateway. Retrying may help."
        }
        ErrorStateReason::NeedFullDiskPermissions => "NymLite needs permission to write its data.",
        ErrorStateReason::SplitTunnel => "Split tunnelling failed to start.",
        ErrorStateReason::NeedsRelaxedIndependenceCriteria => {
            "Not enough independent gateways are available for this selection."
        }
        ErrorStateReason::NeedsDeviceLocation => "Device location is needed for this selection.",
        ErrorStateReason::CredentialFetchingFailed => "Could not fetch connection credentials.",
        ErrorStateReason::NoCredentialAvailable => "No connection credential is available.",
        ErrorStateReason::ConnectionAttemptsExceeded => {
            "The connection did not succeed after several attempts."
        }
        ErrorStateReason::SetLocalDnsResolverConfig => {
            "Connection failed (set-local-dns-resolver-config)."
        }
        ErrorStateReason::Internal(detail) if detail.is_empty() => {
            "Connection failed due to an internal error."
        }
        ErrorStateReason::Internal(detail) => {
            return format!("Connection failed: {detail}");
        }
    };
    message.to_owned()
}

#[cfg(test)]
mod tests {
    use nym_vpn_lib_types::{
        EstablishConnectionState, SelectorFallbackState, TunnelState, TunnelType,
    };

    use super::*;
    use crate::bridge::DaemonInfo;

    fn info() -> DaemonInfo {
        DaemonInfo {
            version: "2026.18.1".to_owned(),
            network: "mainnet".to_owned(),
            git_commit: "abc1234".to_owned(),
        }
    }

    fn ok_daemon() -> DaemonState {
        DaemonState::Ok(info())
    }

    fn connecting(retry_attempt: u32) -> TunnelState {
        TunnelState::Connecting {
            retry_attempt,
            state: EstablishConnectionState::ConnectingTunnel,
            selector_fallback_state: SelectorFallbackState::default(),
            tunnel_type: TunnelType::Wireguard,
            connection_data: None,
        }
    }

    #[test]
    fn starting_before_first_daemon_message() {
        let status = status_info(None, None, None);
        assert_eq!(status.label, "Starting…");
        assert_eq!(status.detail, "Checking service");
        assert_eq!(status.tone, Tone::Warn);
        assert!(status.pulse);
    }

    #[test]
    fn daemon_down_and_refused() {
        let down = status_info(Some(&DaemonState::Down("pipe missing".into())), None, None);
        assert_eq!(down.label, "Service offline");
        assert_eq!(down.detail, "nym-vpnd is not reachable");
        assert_eq!(down.tone, Tone::Err);
        assert!(!down.pulse);

        let refused = status_info(Some(&DaemonState::AuthDenied), None, None);
        assert_eq!(refused.label, "Service refused");
        assert_eq!(refused.detail, "Authentication denied");
        assert_eq!(refused.tone, Tone::Err);
        assert!(!refused.pulse);
    }

    #[test]
    fn version_mismatch() {
        let state = DaemonState::NonCompat {
            info: info(),
            requirement: ">=2026.18.1".into(),
        };
        let status = status_info(Some(&state), None, None);
        assert_eq!(status.label, "Version mismatch");
        assert_eq!(status.detail, "Daemon 2026.18.1 needs >=2026.18.1");
        assert_eq!(status.tone, Tone::Warn);
        assert!(!status.pulse);
    }

    #[test]
    fn disconnected_when_no_tunnel_state_or_disconnected() {
        // Deliberate deviation from legacy: its green "Service connected"
        // fallback for these states read as "still connected" after a
        // tunnel drop, hiding the disconnect from the user.
        for tunnel in [None, Some(TunnelState::Disconnected)] {
            let status = status_info(Some(&ok_daemon()), tunnel.as_ref(), None);
            assert_eq!(status.label, "Disconnected");
            assert_eq!(status.detail, "daemon v2026.18.1 · mainnet");
            assert_eq!(status.tone, Tone::Neutral);
            assert!(!status.pulse);
        }
    }

    #[test]
    fn connecting_first_attempt_and_retry() {
        let first = status_info(
            Some(&ok_daemon()),
            Some(&connecting(0)),
            Some("stale error"),
        );
        assert_eq!(first.label, "Connecting…");
        assert_eq!(
            first.detail,
            "Establishing the tunnel · daemon v2026.18.1 · mainnet"
        );
        assert_eq!(first.tone, Tone::Warn);
        assert!(first.pulse);

        let retry = status_info(Some(&ok_daemon()), Some(&connecting(2)), None);
        assert_eq!(retry.label, "Reconnecting…");
        assert_eq!(
            retry.detail,
            "Retry attempt 2 · daemon v2026.18.1 · mainnet"
        );
        assert!(retry.pulse);
    }

    #[test]
    fn disconnecting_actions() {
        let cases = [
            (
                ActionAfterDisconnect::Nothing,
                "Disconnecting…",
                "Closing the tunnel",
            ),
            (
                ActionAfterDisconnect::Error,
                "Disconnecting…",
                "Closing the tunnel",
            ),
            (
                ActionAfterDisconnect::Reconnect,
                "Reconnecting…",
                "Reconnecting the tunnel",
            ),
            (
                ActionAfterDisconnect::Offline,
                "Reconnecting…",
                "Network lost, rejoining",
            ),
        ];
        for (action, label, detail) in cases {
            let tunnel = TunnelState::Disconnecting {
                after_disconnect: action,
            };
            let status = status_info(Some(&ok_daemon()), Some(&tunnel), None);
            assert_eq!(status.label, label);
            assert_eq!(
                status.detail,
                format!("{detail} · daemon v2026.18.1 · mainnet")
            );
            assert_eq!(status.tone, Tone::Warn);
            assert!(status.pulse);
        }
    }

    #[test]
    fn offline_states() {
        let waiting = status_info(
            Some(&ok_daemon()),
            Some(&TunnelState::Offline { reconnect: true }),
            None,
        );
        assert_eq!(waiting.label, "Reconnecting…");
        assert_eq!(
            waiting.detail,
            "Waiting for the network to come back · daemon v2026.18.1 · mainnet"
        );
        assert!(waiting.pulse);

        let offline = status_info(
            Some(&ok_daemon()),
            Some(&TunnelState::Offline { reconnect: false }),
            None,
        );
        assert_eq!(offline.label, "Offline");
        assert_eq!(
            offline.detail,
            "No network connection · daemon v2026.18.1 · mainnet"
        );
        assert!(!offline.pulse);
    }

    #[test]
    fn tunnel_error_uses_mapping_or_override() {
        let tunnel = TunnelState::Error(ErrorStateReason::BandwidthExceeded);
        let status = status_info(Some(&ok_daemon()), Some(&tunnel), None);
        assert_eq!(status.label, "Connection failed");
        assert_eq!(
            status.detail,
            "This account has used all of its bandwidth. · daemon v2026.18.1 · mainnet"
        );
        assert_eq!(status.tone, Tone::Err);
        assert!(!status.pulse);

        let overridden = status_info(Some(&ok_daemon()), Some(&tunnel), Some("command failed"));
        assert_eq!(
            overridden.detail,
            "command failed · daemon v2026.18.1 · mainnet"
        );

        assert_eq!(
            describe_tunnel_error(&ErrorStateReason::Internal("boom".into())),
            "Connection failed: boom"
        );
        assert_eq!(
            describe_tunnel_error(&ErrorStateReason::SetDns),
            "Could not configure DNS."
        );
    }
}
