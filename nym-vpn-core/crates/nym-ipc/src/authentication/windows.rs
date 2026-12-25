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

/// Client executable names the daemon accepts, expected to sit next
/// to `nym-vpnd.exe` in the (admin-writable) install directory: the
/// GUI, plus our own CLI (`nym-vpnc`) — the CLI is shipped in the
/// payload specifically so documented recovery commands (e.g.
/// `nym-vpnc lockdown set off` when lockdown has stranded the
/// machine and the GUI is unusable) can authenticate. A CLI binary
/// copied anywhere else is still rejected.
const EXPECTED_CLIENT_EXES: &[&str] = &["NymLite.exe", "nym-vpnc.exe"];

/// Expected client paths for a daemon at `daemon_exe`: each accepted
/// client executable next to it. Pure; unit-tested.
fn expected_client_paths_for(daemon_exe: &Path) -> Vec<PathBuf> {
    match daemon_exe.parent() {
        Some(dir) => EXPECTED_CLIENT_EXES.iter().map(|ex| dir.join(ex)).collect(),
        None => Vec::new(),
    }
}

/// Case-insensitive exact-path equality for Windows paths (separator
/// and `\\?\` prefix differences normalized away). Pure; unit-tested.
fn paths_equal(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> String {
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let s = s.trim_end_matches('\\').to_ascii_lowercase();
        // Lexically resolve `.`/`..` segments so a client path spelled
        // with dot segments compares equal to the canonical spelling
        // (and a traversal spelling cannot smuggle a different dir
        // past the check). 8.3 short names and junctions are *not*
        // resolved here — those stay fail-closed (rejected).
        let mut out: Vec<&str> = Vec::new();
        for seg in s.split('\\') {
            match seg {
                "" | "." => {}
                ".." => {
                    // Never pop the drive/anchor segment (e.g. `c:`).
                    if out.len() > 1 {
                        out.pop();
                    }
                }
                seg => out.push(seg),
            }
        }
        out.join("\\")
    }
    norm(a) == norm(b)
}

/// Whether `client_exe` is the expected sibling client of the daemon
/// at `daemon_exe`. Pure; unit-tested.
fn client_is_expected_for(daemon_exe: &Path, client_exe: &Path) -> bool {
    expected_client_paths_for(daemon_exe)
        .iter()
        .any(|expected| paths_equal(client_exe, expected))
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
    // Debug-only developer override; compiled out of release builds
    // entirely (`#[cfg]` on the block, not just a runtime check).
    #[cfg(debug_assertions)]
    if std::env::var_os("NYMLITE_ALLOW_ANY_CLIENT").is_some_and(|v| v == "1") {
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
        // Our own CLI is accepted only as a sibling in the install
        // dir (shipped in the payload for lockdown recovery)...
        assert!(client_is_expected_for(
            daemon,
            Path::new(r"C:\Program Files\NymLite\nym-vpnc.exe"),
        ));
        // ...but the same CLI from anywhere else is rejected.
        assert!(!client_is_expected_for(
            daemon,
            Path::new(r"C:\Users\mallory\Downloads\nym-vpnc.exe"),
        ));
        assert!(!client_is_expected_for(daemon, Path::new("nym-vpnd.exe")));
    }

    #[test]
    fn dot_segments_are_normalized_but_traversal_is_rejected() {
        let expected = Path::new(r"C:\Program Files\NymLite\NymLite.exe");
        // `.` segments and redundant separators normalize away.
        assert!(paths_equal(
            Path::new(r"C:\Program Files\.\NymLite\NymLite.exe"),
            expected,
        ));
        assert!(paths_equal(
            Path::new(r"C:\Program Files\NymLite\.\NymLite.exe"),
            expected,
        ));
        // `..` that resolves back to the install dir matches...
        assert!(paths_equal(
            Path::new(r"C:\Program Files\Other\..\NymLite\NymLite.exe"),
            expected,
        ));
        // ...but traversal escaping the install dir does not.
        assert!(!paths_equal(
            Path::new(r"C:\Program Files\NymLite\..\Downloads\NymLite.exe"),
            expected,
        ));
        assert!(!paths_equal(
            Path::new(r"C:\Program Files\NymLite\..\..\Downloads\NymLite.exe"),
            expected,
        ));
        // 8.3 short names are not resolved (fail-closed by design).
        assert!(!paths_equal(
            Path::new(r"C:\PROGRA~1\NymLite\NymLite.exe"),
            Path::new(r"C:\Program Files\NymLite\NymLite.exe"),
        ));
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
