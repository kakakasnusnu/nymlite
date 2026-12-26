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

/// Normalized (lowercased, dot-segments resolved) path string used
/// by `paths_equal` and `is_under_any_dir`. Pure; unit-tested via
/// those helpers.
fn normalize_path(p: &Path) -> String {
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

/// Case-insensitive exact-path equality for Windows paths (separator
/// and `\\?\` prefix differences normalized away). Pure; unit-tested.
fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_path(a) == normalize_path(b)
}

/// Whether `path` is strictly under one of `dirs` (lexical,
/// normalized; a separator boundary is required so lookalike
/// prefixes like `C:\Program Files Evil` do not match). Pure;
/// unit-tested.
fn is_under_any_dir(path: &Path, dirs: &[&str]) -> bool {
    let p = normalize_path(path);
    dirs.iter().any(|d| {
        let base = normalize_path(Path::new(d));
        p.len() > base.len() && p.starts_with(&base) && p.as_bytes()[base.len()] == b'\\'
    })
}

/// Whether the daemon's own directory is an admin-only location
/// (under %ProgramFiles%). The location-pinned auth is only sound
/// there: in a user-writable directory any local process could
/// place a same-named client next to the daemon. The daemon itself
/// enforces this (not just the installer) and fails closed.
/// Pure given the candidate list; unit-tested.
fn daemon_dir_is_admin_location_for(daemon_exe: &Path, program_files_dirs: &[&str]) -> bool {
    daemon_exe
        .parent()
        .is_some_and(|dir| is_under_any_dir(dir, program_files_dirs))
}

/// Program Files directories from the registry
/// (`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion`:
/// `ProgramFilesDir` / `ProgramW6432Dir`). Registry values are not
/// settable by unprivileged users, unlike process environment
/// variables — prefer these over the env fallback below.
fn registry_program_files_dirs() -> Vec<String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let subkey = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion");
    let mut hkey = HKEY(std::ptr::null_mut());
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR::from_raw(subkey.as_ptr()),
            None,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if opened.is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for name in ["ProgramFilesDir", "ProgramW6432Dir"] {
        let value_w = wide(name);
        let mut size: u32 = 0;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                windows::core::PCWSTR::from_raw(value_w.as_ptr()),
                None,
                None,
                None,
                Some(&mut size),
            )
        };
        if status.is_err() || size == 0 {
            continue;
        }
        let mut buf = vec![0u8; size as usize];
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                windows::core::PCWSTR::from_raw(value_w.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if status.is_ok() {
            let units: Vec<u16> = buf[..size as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            let value = String::from_utf16_lossy(&units);
            if !value.is_empty() && !out.contains(&value) {
                out.push(value);
            }
        }
    }
    let _ = unsafe { RegCloseKey(hkey) };
    out
}

/// Program Files candidates for this process: registry values
/// first (not user-poisonable), then the standard env vars, plus
/// the canonical x64 location as a fallback.
fn program_files_candidates() -> Vec<String> {
    let mut out: Vec<String> = registry_program_files_dirs();
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
            && !out.contains(&v)
        {
            out.push(v);
        }
    }
    let fallback = r"C:\Program Files".to_owned();
    if !out.contains(&fallback) {
        out.push(fallback);
    }
    out
}

/// Whether `client_exe` is an expected sibling client of the daemon
/// at `daemon_exe`, given Program Files candidates for the
/// admin-location check. Pure; unit-tested.
fn client_is_expected_for_in(
    daemon_exe: &Path,
    client_exe: &Path,
    program_files_dirs: &[&str],
) -> bool {
    daemon_dir_is_admin_location_for(daemon_exe, program_files_dirs)
        && expected_client_paths_for(daemon_exe)
            .iter()
            .any(|expected| paths_equal(client_exe, expected))
}

/// Well-known SID encodings (revision 1, little-endian
/// subauthorities) for the only principals trusted with write
/// access to the daemon directory: SYSTEM, Builtin Administrators,
/// TrustedInstaller (S-1-5-80-956008885-3418522649-1831038044-
/// 1853292631-2271478464) and CREATOR OWNER (S-1-3-0; present on
/// inherited %ProgramFiles% ACLs, resolves to the creating admin
/// account). Byte-exact against a live stock %ProgramFiles% ACL —
/// see the regression pins in the classifier test.
/// Any other SID holding write — Everyone, Users, or a specific
/// unprivileged user — rejects.
const SID_SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
const SID_CREATOR_OWNER: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
const SID_ADMINS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0];
const SID_TRUSTED_INSTALLER: [u8; 32] = [
    1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 0xb5, 0x89, 0xfb, 0x38, 0x19, 0x84, 0xc2, 0xcb, 0x5c,
    0x6c, 0x23, 0x6d, 0x57, 0x00, 0x77, 0x6e, 0xc0, 0x02, 0x64, 0x87,
];

/// Write bits in an access mask: FILE_WRITE_DATA | FILE_ADD_FILE |
/// FILE_WRITE_EA | FILE_DELETE_CHILD | FILE_WRITE_ATTRIBUTES |
/// DELETE | GENERIC_WRITE | GENERIC_ALL | WRITE_DAC | WRITE_OWNER.
const BROAD_WRITE_MASK: u32 = 0x0002
    | 0x0004
    | 0x0010
    | 0x0040
    | 0x0100
    | 0x0001_0000
    | 0x4000_0000
    | 0x1000_0000
    | 0x0004_0000
    | 0x0008_0000;

/// Whether a SID is one of the trusted principals above.
fn sid_is_trusted(sid: &[u8]) -> bool {
    sid == SID_SYSTEM
        || sid == SID_ADMINS
        || sid == SID_TRUSTED_INSTALLER
        || sid == SID_CREATOR_OWNER
}

/// Pure classifier: an ACCESS_ALLOWED ACE (type 0) granting write
/// to any principal outside the trusted allowlist counts as an
/// unprivileged write grant on the daemon directory. Unit-tested.
fn ace_is_unprivileged_write(sid: &[u8], mask: u32, ace_type: u8) -> bool {
    ace_type == 0 && mask & BROAD_WRITE_MASK != 0 && !sid_is_trusted(sid)
}

/// Whether the daemon directory's DACL grants write only to
/// SYSTEM / Administrators / TrustedInstaller / Creator Owner.
/// Defense in depth on top of the %ProgramFiles% prefix check: a
/// lax-ACL subdirectory someone else created under Program Files
/// must not qualify. Fail-closed: any API error or unreadable ACL
/// rejects.
fn daemon_dir_acl_is_admin_only(dir: &Path) -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL},
        Security::{
            ACL,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            DACL_SECURITY_INFORMATION, GetAce, OWNER_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        },
    };
    let wide: Vec<u16> = dir
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        match CreateFileW(
            windows::core::PCWSTR::from_raw(wide.as_ptr()),
            0x8000_0000, // GENERIC_READ
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return false,
        }
    };
    let result = unsafe {
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut owner = windows::Win32::Security::PSID(std::ptr::null_mut());
        let mut group = windows::Win32::Security::PSID(std::ptr::null_mut());
        let mut sd = windows::Win32::Security::PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        // OWNER must be requested explicitly: with DACL-only, the
        // owner out-param comes back NULL and the owner check below
        // would reject every directory.
        let status = GetSecurityInfo(
            HANDLE(handle.0),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&raw mut owner),
            Some(&raw mut group),
            Some(&mut dacl),
            None,
            Some(&raw mut sd),
        );
        let mut broad_write = status.is_err() || dacl.is_null();
        // The directory owner implicitly holds WRITE_DAC, so an
        // untrusted owner defeats a clean-looking DACL. Fail closed
        // unless the owner is a trusted principal.
        if status.is_ok() {
            if owner.0.is_null() {
                broad_write = true;
            } else {
                let base = owner.0 as *const u8;
                let sid_len = 8 + 4 * (*base.add(1)) as usize;
                let sid = std::slice::from_raw_parts(base, sid_len);
                if !sid_is_trusted(sid) {
                    broad_write = true;
                }
            }
        }
        if status.is_ok() && !dacl.is_null() && !broad_write {
            // Iterate ACEs: header is AceType(u8), AceFlags(u8),
            // AceSize(u16); allowed ACEs follow with AccessMask(u32)
            // then the SID.
            let acl_count = (*dacl).AceCount;
            for i in 0..u32::from(acl_count) {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, i, &mut ace).is_err() || ace.is_null() {
                    broad_write = true;
                    break;
                }
                let base = ace as *const u8;
                let ace_type = *base;
                let ace_size = u16::from_ne_bytes([*base.add(2), *base.add(3)]) as usize;
                // Malformed or unhandled ACE shapes fail closed:
                // only plain allowed (0) / denied (1) ACEs are
                // interpreted; object/callback/audit ACE types and
                // truncated ACEs reject rather than being skipped.
                if ace_size < 10 || (ace_type != 0 && ace_type != 1) {
                    broad_write = true;
                    break;
                }
                if ace_type == 0 {
                    let mask = u32::from_ne_bytes([
                        *base.add(4),
                        *base.add(5),
                        *base.add(6),
                        *base.add(7),
                    ]);
                    let sid_len = {
                        let count = (*base.add(9)) as usize;
                        8 + 4 * count
                    };
                    if ace_size < 8 + sid_len {
                        broad_write = true;
                        break;
                    }
                    let sid = std::slice::from_raw_parts(base.add(8), sid_len);
                    if ace_is_unprivileged_write(sid, mask, ace_type) {
                        broad_write = true;
                        break;
                    }
                }
            }
        }
        // GetSecurityInfo allocates ONE block: the owner/group/DACL
        // pointers point *inside* the security-descriptor allocation
        // at sd. Only sd may be LocalFree'd — freeing owner/group
        // (interior pointers) heap-corrupts the process
        // (STATUS_HEAP_CORRUPTION, 0xC0000374), which killed
        // nym-vpnd silently at startup. Free only on success.
        if status.is_ok() && !sd.0.is_null() {
            let _ = windows::Win32::Foundation::LocalFree(Some(HLOCAL(sd.0)));
        }
        !broad_write
    };
    let _ = unsafe { CloseHandle(handle) };
    result
}

/// Whether `client_exe` is the expected sibling client of the daemon
/// at `daemon_exe` (using this process's Program Files candidates).
/// The daemon path is canonicalized first (junctions/symlinks
/// resolved) and its directory DACL must not grant broad write.
fn client_is_expected_for(daemon_exe: &Path, client_exe: &Path) -> bool {
    // Fail closed if either path cannot be canonicalized: a lexical
    // fallback would reopen the junction/symlink spelling gap.
    let Ok(resolved) = std::fs::canonicalize(daemon_exe) else {
        return false;
    };
    let Some(dir) = resolved.parent() else {
        return false;
    };
    if !daemon_dir_acl_is_admin_only(dir) {
        return false;
    }
    // Canonicalize the client path too (mirrors the daemon side):
    // junctions/symlinks in the client spelling must not bypass the
    // sibling check. Fail closed when it cannot be canonicalized
    // (e.g. the client exited mid-check).
    let Ok(client_resolved) = std::fs::canonicalize(client_exe) else {
        return false;
    };
    let candidates = program_files_candidates();
    let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
    client_is_expected_for_in(&resolved, &client_resolved, &refs)
}

/// Whether this daemon executable itself lives in a trusted
/// admin-only location: canonicalized path under Program Files AND
/// a directory DACL granting write only to trusted principals.
/// Used by `nym-vpnd` startup so a daemon binary in a user-writable
/// directory refuses to run at all (not merely refuse IPC clients).
/// Fails closed on any canonicalization error.
pub fn daemon_exe_in_trusted_location() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(resolved) = std::fs::canonicalize(&exe) else {
        return false;
    };
    let Some(dir) = resolved.parent() else {
        return false;
    };
    if !daemon_dir_acl_is_admin_only(dir) {
        return false;
    }
    let candidates = program_files_candidates();
    let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
    daemon_dir_is_admin_location_for(&resolved, &refs)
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
    fn daemon_dir_acl_probe_does_not_crash() {
        // Regression: GetSecurityInfo returns owner/group/DACL
        // pointers *inside* the single SD allocation; only the SD
        // pointer may be LocalFree'd. Freeing the interior pointers
        // heap-corrupts the process (0xC0000374) — this is what
        // killed nym-vpnd at startup. The probe must simply return.
        let _ = daemon_dir_acl_is_admin_only(&std::env::temp_dir());
        let _ = daemon_dir_acl_is_admin_only(&std::env::current_dir().unwrap_or_default());
    }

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
        assert!(client_is_expected_for_in(
            daemon,
            Path::new(r"C:\Program Files\NymLite\NymLite.exe"),
            &["C:\\Program Files"],
        ));
        assert!(!client_is_expected_for_in(
            daemon,
            Path::new(r"C:\Users\mallory\Downloads\NymLite.exe"),
            &["C:\\Program Files"],
        ));
        // Our own CLI is accepted only as a sibling in the install
        // dir (shipped in the payload for lockdown recovery)...
        assert!(client_is_expected_for_in(
            daemon,
            Path::new(r"C:\Program Files\NymLite\nym-vpnc.exe"),
            &["C:\\Program Files"],
        ));
        // ...but the same CLI from anywhere else is rejected.
        assert!(!client_is_expected_for_in(
            daemon,
            Path::new(r"C:\Users\mallory\Downloads\nym-vpnc.exe"),
            &["C:\\Program Files"],
        ));
        assert!(!client_is_expected_for_in(
            daemon,
            Path::new("nym-vpnd.exe"),
            &["C:\\Program Files"]
        ));
    }

    #[test]
    fn daemon_outside_program_files_rejects_even_sibling_clients() {
        let pf = [r"C:\Program Files"];
        // Daemon in a user-writable dir: even a perfect sibling
        // client is rejected — the daemon enforces its own boundary.
        let rogue = Path::new(r"C:\Users\mallory\NymLite\nym-vpnd.exe");
        assert!(!client_is_expected_for_in(
            rogue,
            Path::new(r"C:\Users\mallory\NymLite\NymLite.exe"),
            &pf,
        ));
        // Daemon under Program Files (incl. a custom subdir): sibling ok.
        let custom = Path::new(r"C:\Program Files\Apps\NymLite\nym-vpnd.exe");
        assert!(client_is_expected_for_in(
            custom,
            Path::new(r"C:\Program Files\Apps\NymLite\NymLite.exe"),
            &pf,
        ));
        // Lookalike prefix directory does not count as Program Files.
        let lookalike = Path::new(r"C:\Program Files Evil\NymLite\nym-vpnd.exe");
        assert!(!client_is_expected_for_in(
            lookalike,
            Path::new(r"C:\Program Files Evil\NymLite\NymLite.exe"),
            &pf,
        ));
        // Traversal spelling that resolves outside Program Files fails.
        let trav = Path::new(r"C:\Program Files\..\Users\mallory\nym-vpnd.exe");
        assert!(!client_is_expected_for_in(
            trav,
            Path::new(r"C:\Users\mallory\NymLite.exe"),
            &pf,
        ));
    }

    #[test]
    fn broad_write_ace_classification() {
        // Everyone + GENERIC_WRITE (allowed ACE) is unprivileged write.
        let everyone: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        assert!(ace_is_unprivileged_write(&everyone, 0x4000_0000, 0));
        // Builtin Users + FILE_WRITE_DATA.
        let users: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0];
        assert!(ace_is_unprivileged_write(&users, 0x0002, 0));
        // FILE_DELETE_CHILD alone is also a write-equivalent grant.
        assert!(ace_is_unprivileged_write(&users, 0x0040, 0));
        // DELETE likewise.
        assert!(ace_is_unprivileged_write(&users, 0x0001_0000, 0));
        // Regression pins (live stock %ProgramFiles% ACL, masks via
        // Get-Acl): Users/Packages ReadAndExecute+Synchronize mask
        // 0x0012_00A9 must NOT trip the write mask (0x0080 in that
        // mask is FILE_READ_ATTRIBUTES, not a write bit), while
        // FILE_WRITE_ATTRIBUTES (0x0100) must.
        assert!(!ace_is_unprivileged_write(&users, 0x0012_00a9, 0));
        assert!(ace_is_unprivileged_write(&users, 0x0100, 0));
        // A specific unprivileged user SID (S-1-5-21-...) + GENERIC_ALL.
        let user: [u8; 28] = [
            1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 42, 0, 0, 0,
        ];
        assert!(ace_is_unprivileged_write(&user, 0x1000_0000, 0));
        // Read-only grant to Everyone is fine.
        assert!(!ace_is_unprivileged_write(&everyone, 0x8000_0000, 0));
        // Deny ACE (type 1) does not grant anything.
        assert!(!ace_is_unprivileged_write(&everyone, 0x4000_0000, 1));
        // Trusted principals with write are fine.
        assert!(!ace_is_unprivileged_write(&SID_SYSTEM, 0x1000_0000, 0));
        assert!(!ace_is_unprivileged_write(&SID_ADMINS, 0x1000_0000, 0));
        assert!(!ace_is_unprivileged_write(
            &SID_TRUSTED_INSTALLER,
            0x1000_0000,
            0
        ));
        assert!(!ace_is_unprivileged_write(
            &SID_CREATOR_OWNER,
            0x1000_0000,
            0
        ));
        // Byte-exact pins from a live stock %ProgramFiles% ACL
        // (independent literals, not the constants under test —
        // asserting against the constants themselves is tautological
        // and previously hid two wrong encodings):
        // CREATOR OWNER is S-1-3-0 (authority 3, subauth 0).
        let creator_owner: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
        assert!(sid_is_trusted(&creator_owner));
        assert_eq!(SID_CREATOR_OWNER, creator_owner);
        // TrustedInstaller:
        // S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464.
        let trusted_installer: [u8; 32] = [
            1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 0xb5, 0x89, 0xfb, 0x38, 0x19, 0x84, 0xc2, 0xcb,
            0x5c, 0x6c, 0x23, 0x6d, 0x57, 0x00, 0x77, 0x6e, 0xc0, 0x02, 0x64, 0x87,
        ];
        assert!(sid_is_trusted(&trusted_installer));
        assert_eq!(SID_TRUSTED_INSTALLER, trusted_installer);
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
