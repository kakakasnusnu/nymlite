// Copyright 2026 - Nym Technologies SA <contact@nymtech.net>
// SPDX-License-Identifier: GPL-3.0-only

use std::path::{Path, PathBuf};

use nym_windows::process::ProcessCertVerifier;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio_stream::Stream;

use crate::{
    authentication::{AuthenticationLayer, AuthenticationMaterial, error::AuthenticationError},
    named_pipe::Connector,
};

pub(crate) type Transport = Connector<tokio::net::windows::named_pipe::NamedPipeServer>;

// NymLite patched-daemon authentication (no code-signing certificate):
//
// The daemon is installed by an elevated, hash-verifying installer
// into an admin-writable directory (e.g. %ProgramFiles%\NymLite)
// alongside the NymLite GUI client. A client is authorized only if its
// executable is the expected sibling client binary in the daemon's own
// directory. Anything that can place an executable there already has
// admin rights, so location pinning is a sound boundary without
// Authenticode. This REPLACES upstream's certificate-serial check and
// its "unsigned daemon skips all client verification" fallback: our
// release builds fail closed — no path match, no RPC access.
//
// Debug builds accept an override env var (NYMLITE_ALLOW_ANY_CLIENT=1)
// so developers can run the daemon from a target directory while the
// client runs elsewhere; the override is compiled out of release
// builds (checked via cfg!(debug_assertions) at compile time below).

/// The one client executable name the daemon accepts, expected to sit
/// next to `nym-vpnd.exe` in the install directory.
const EXPECTED_CLIENT_EXE: &str = "NymLite.exe";

/// Expected client path for a daemon at `daemon_exe`:
/// `NymLite.exe` next to it. Pure; unit-tested.
fn expected_client_path_for(daemon_exe: &Path) -> Option<PathBuf> {
    daemon_exe.parent().map(|dir| dir.join(EXPECTED_CLIENT_EXE))
}

/// Case-insensitive exact-path equality for Windows paths (separator
/// and `\\?\` prefix differences normalized away). Pure; unit-tested.
fn paths_equal(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> String {
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        s.trim_end_matches('\\').to_ascii_lowercase()
    }
    norm(a) == norm(b)
}

/// Whether `client_exe` is the expected sibling client of the daemon
/// at `daemon_exe`. Pure; unit-tested.
fn client_is_expected_for(daemon_exe: &Path, client_exe: &Path) -> bool {
    expected_client_path_for(daemon_exe).is_some_and(|expected| paths_equal(client_exe, &expected))
}

/// Whether `client_exe` is the expected sibling client of this daemon.
fn client_is_expected(client_exe: &Path) -> bool {
    std::env::current_exe()
        .ok()
        .is_some_and(|daemon_exe| client_is_expected_for(&daemon_exe, client_exe))
}

fn verify(stream: &Connector<NamedPipeServer>) -> Result<(), nym_windows::process::Error> {
    let client_process = ProcessCertVerifier::try_from(&stream.0)?;
    let client_exe = client_process.exe_path()?;
    if client_is_expected(&client_exe) {
        Ok(())
    } else {
        tracing::debug!(
            "Client location check failed: {} is not the expected sibling client",
            client_exe.display()
        );
        Err(nym_windows::process::Error::ClientLocationMismatch)
    }
}

// The client must be our own signed-by-location GUI binary residing
// next to the daemon (see module comment). The upstream
// certificate-serial material is accepted for API compatibility and
// ignored.
pub(crate) async fn is_authenticated(
    stream: &mut Transport,
    _auth_material: AuthenticationMaterial,
) -> Result<(), AuthenticationError> {
    if cfg!(debug_assertions)
        && std::env::var_os("NYMLITE_ALLOW_ANY_CLIENT").is_some_and(|v| v == "1")
    {
        return Ok(());
    }
    if let Err(err) = verify(stream) {
        tracing::debug!("Client location verification failed: {err:?}");
        Err(AuthenticationError::AuthorizationDenied)
    } else {
        Ok(())
    }
}

pub(crate) fn incoming(
    named_pipe: crate::named_pipe::NamedPipeListener,
    auth_material: AuthenticationMaterial,
) -> std::io::Result<impl Stream<Item = std::io::Result<Transport>>> {
    let listener = Box::pin(named_pipe.incoming()?);
    // Fail closed: authentication is always on for the patched daemon,
    // regardless of how this binary itself is signed.
    let auth_layer = AuthenticationLayer::new(listener, Some(auth_material));
    Ok(auth_layer.stream())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_client_path_matches_case_insensitively() {
        assert!(paths_equal(
            Path::new(r"C:\Program Files\NymLite\NymLite.exe"),
            Path::new(r"c:\program files\nymlite\nymlite.exe"),
        ));
        assert!(paths_equal(
            Path::new(r"C:\Program Files\NymLite\NymLite.exe"),
            Path::new(r"\\?\C:\Program Files\NymLite\NymLite.exe"),
        ));
    }

    #[test]
    fn sibling_client_of_daemon_matches_explicitly() {
        let daemon = Path::new(r"C:\Program Files\NymLite\nym-vpnd.exe");
        assert!(client_is_expected_for(
            daemon,
            Path::new(r"C:\Program Files\NymLite\NymLite.exe"),
        ));
        assert!(!client_is_expected_for(
            daemon,
            Path::new(r"C:\Users\mallory\Downloads\NymLite.exe"),
        ));
        assert!(!client_is_expected_for(
            daemon,
            Path::new(r"C:\Program Files\NymLite\nym-vpnc.exe"),
        ));
        assert!(!client_is_expected_for(daemon, Path::new("nym-vpnd.exe")));
    }

    #[test]
    fn other_paths_do_not_match() {
        let expected = Path::new(r"C:\Program Files\NymLite\NymLite.exe");
        // Different directory (e.g. a user-writable copy) is rejected.
        assert!(!paths_equal(
            Path::new(r"C:\Users\mallory\Downloads\NymLite.exe"),
            expected,
        ));
        // The daemon itself, and lookalikes, are not the client.
        assert!(!paths_equal(
            Path::new(r"C:\Program Files\NymLite\nym-vpnd.exe"),
            expected,
        ));
        assert!(!paths_equal(
            Path::new(r"C:\Program Files\NymLite\NymLite2.exe"),
            expected,
        ));
        assert!(!paths_equal(
            Path::new(r"C:\Program Files\NymLite\sub\NymLite.exe"),
            expected,
        ));
    }
}
