//! Single-instance guard (named mutex) and focus-existing handoff.
//!
//! The mutex name uses the explicit, binary-name-independent
//! `Local\NymLite.SingleInstance.` prefix plus a hash of the normalized
//! executable path, so two copies of the same NymLite binary in the same
//! session share one instance while a separate build/worktree can still run
//! independently. During the `nymlite-desktop.exe` -> `NymLite.exe` cutover
//! the process claims the mutex names for both cutover filenames in its
//! directory, so an old-named binary and the renamed binary cannot run side by
//! side and either one focuses the other. The first instance creates a hidden
//! shell window with [`SHELL_WINDOW_CLASS`]; a second launch posts
//! `WM_APP_REOPEN` to it and exits immediately.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Hidden Win32 window class owned by `tray.rs`. Binary-name independent.
pub const SHELL_WINDOW_CLASS: &str = "NymLiteShellWindow";
/// Main window title (legacy `APP_NAME`).
pub const APP_TITLE: &str = "NymLite";
/// Posted by a second launch to wake/focus the existing instance.
pub const WM_APP_REOPEN: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// Stable, explicitly NymLite-branded mutex prefix (not derived from the exe
/// filename; paths are compared case-insensitively and slash-normalized).
pub const SINGLE_INSTANCE_PREFIX: &str = "Local\\NymLite.SingleInstance.";
/// Final cutover binary name.
pub const EXE_NAME: &str = "NymLite.exe";
/// Pre-cutover binary name accepted as a same-directory alias for the
/// single-instance mutex.
pub const LEGACY_EXE_NAME: &str = "nymlite-desktop.exe";

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Deterministic mutex name for an executable path. Windows paths compare
/// case-insensitively and accept either slash, so normalize both first.
pub fn single_instance_name_for(exe: &Path) -> String {
    let normalized = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    format!(
        "{SINGLE_INSTANCE_PREFIX}{:016x}",
        fnv1a_64(normalized.as_bytes())
    )
}

fn cutover_alias_path(exe: &Path) -> Option<PathBuf> {
    let file_name = exe.file_name()?.to_str()?;
    let parent = exe.parent()?;
    if file_name.eq_ignore_ascii_case(EXE_NAME) {
        Some(parent.join(LEGACY_EXE_NAME))
    } else if file_name.eq_ignore_ascii_case(LEGACY_EXE_NAME) {
        Some(parent.join(EXE_NAME))
    } else {
        None
    }
}

/// Mutex names claimed by a process running `exe`: its own path-derived name
/// plus, during the cutover, the alias-name mutex for the other cutover
/// filename in the same directory (matching the pre-rename binary's mutex).
pub fn mutex_names_for(exe: &Path) -> Vec<String> {
    let mut names = vec![single_instance_name_for(exe)];
    if let Some(alias) = cutover_alias_path(exe) {
        let alias_name = single_instance_name_for(&alias);
        if !names.contains(&alias_name) {
            names.push(alias_name);
        }
    }
    names
}

pub fn current_single_instance_name() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("NymLite.exe"));
    single_instance_name_for(&exe)
}

/// Keeps the named mutex handles alive for the lifetime of the process.
pub struct SingleInstanceGuard {
    handles: Vec<windows_sys::Win32::Foundation::HANDLE>,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        for handle in &self.handles {
            if !handle.is_null() {
                unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(*handle);
                }
            }
        }
    }
}

pub enum Claim {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
}

/// Creates the per-exe named mutexes (including the cutover alias in the same
/// directory). Returns `AlreadyRunning` when another process already owns one.
#[cfg(windows)]
pub fn claim(exe: &Path) -> Result<Claim, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let mut handles = Vec::new();
    for name in mutex_names_for(exe) {
        let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name_w.as_ptr()) };
        if handle.is_null() {
            for held in handles {
                unsafe { CloseHandle(held) };
            }
            return Err(format!(
                "could not create single-instance mutex ({})",
                std::io::Error::last_os_error()
            ));
        }
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_exists {
            unsafe { CloseHandle(handle) };
            for held in handles {
                unsafe { CloseHandle(held) };
            }
            return Ok(Claim::AlreadyRunning);
        }
        handles.push(handle);
    }
    Ok(Claim::Acquired(SingleInstanceGuard { handles }))
}

#[cfg(not(windows))]
pub fn claim(_exe: &Path) -> Result<Claim, String> {
    Err("single-instance mutex is only implemented on Windows".to_owned())
}

/// Asks the first instance to show/focus its window. Retries briefly while a
/// just-started first instance is still creating its hidden shell window.
#[cfg(windows)]
pub fn focus_existing_instance() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, PostMessageW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };

    let class_w: Vec<u16> = SHELL_WINDOW_CLASS
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let title_w: Vec<u16> = APP_TITLE.encode_utf16().chain(std::iter::once(0)).collect();

    for attempt in 0..40 {
        let shell_window = unsafe { FindWindowW(class_w.as_ptr(), std::ptr::null()) };
        if !shell_window.is_null() {
            // Waking the existing instance lets the UI thread run the same
            // Show/Focus path as the tray menu.
            unsafe { PostMessageW(shell_window, WM_APP_REOPEN, 0, 0) };
            return true;
        }
        // Fallback before the hidden shell window exists: focus the main
        // eframe window directly if it is already around.
        let main_window = unsafe { FindWindowW(std::ptr::null(), title_w.as_ptr()) };
        if !main_window.is_null() {
            unsafe {
                ShowWindow(main_window, SW_RESTORE);
                ShowWindow(main_window, SW_SHOW);
                SetForegroundWindow(main_window);
            }
            return true;
        }
        if attempt < 39 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    false
}

#[cfg(not(windows))]
pub fn focus_existing_instance() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_name_is_deterministic_and_case_slash_normalized() {
        let a = single_instance_name_for(Path::new(r"C:\Program Files\NymLite\NymLite.exe"));
        let b = single_instance_name_for(Path::new(r"c:/program files/nymlite/nymlite.exe"));
        assert_eq!(a, b);
        assert!(a.starts_with("Local\\NymLite.SingleInstance."));
        assert_eq!(a.len(), "Local\\NymLite.SingleInstance.".len() + 16);
        assert!(a.chars().all(|ch| ch.is_ascii_graphic()));
        assert!(!a.contains(' '));

        let other = single_instance_name_for(Path::new(r"C:\Other\NymLite.exe"));
        assert_ne!(a, other);
    }

    #[test]
    fn fnv_hash_is_stable() {
        assert_eq!(fnv1a_64(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn cutover_alias_mutexes_are_shared_by_legacy_and_renamed_exe() {
        let old = Path::new(r"C:\Program Files\NymLite\nymlite-desktop.exe");
        let new = Path::new(r"C:\Program Files\NymLite\NymLite.exe");
        let old_names = mutex_names_for(old);
        let new_names = mutex_names_for(new);
        // Each process claims its own mutex plus the other cutover filename's
        // same-directory mutex, so the old and renamed binaries exclude each
        // other while unrelated paths stay independent.
        assert!(new_names.contains(&single_instance_name_for(old)));
        assert!(old_names.contains(&single_instance_name_for(new)));
        assert_eq!(old_names.len(), 2);
        assert_eq!(new_names.len(), 2);
        let unrelated = mutex_names_for(Path::new(r"C:\Other\NymLite-2026.exe"));
        assert_eq!(
            unrelated,
            vec![single_instance_name_for(Path::new(
                r"C:\Other\NymLite-2026.exe"
            ))]
        );
    }

    #[test]
    fn constants_match_legacy_title_and_shell_class() {
        assert_eq!(APP_TITLE, "NymLite");
        assert_eq!(SHELL_WINDOW_CLASS, "NymLiteShellWindow");
        assert!(SINGLE_INSTANCE_PREFIX.starts_with("Local\\NymLite"));
        assert_eq!(EXE_NAME, "NymLite.exe");
        assert_eq!(LEGACY_EXE_NAME, "nymlite-desktop.exe");
    }
}
