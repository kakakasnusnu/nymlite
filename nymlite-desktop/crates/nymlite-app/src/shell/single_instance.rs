//! Single-instance guard (named mutex) and focus-existing handoff.
//!
//! The mutex name is derived deterministically from the normalized executable
//! path, so two copies of the same NymLite binary in the same session share
//! one instance while a separate build/worktree can still run independently.
//! The first instance creates a hidden shell window with
//! [`SHELL_WINDOW_CLASS`]; a second launch posts `WM_APP_REOPEN` to it and
//! exits immediately.

use std::path::Path;
use std::time::Duration;

/// Hidden Win32 window class owned by `tray.rs`.
pub const SHELL_WINDOW_CLASS: &str = "NymLiteShellWindow";
/// Main window title (legacy `APP_NAME`).
pub const APP_TITLE: &str = "NymLite";
/// Posted by a second launch to wake/focus the existing instance.
pub const WM_APP_REOPEN: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 1;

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
        "Local\\NymLite.SingleInstance.{:016x}",
        fnv1a_64(normalized.as_bytes())
    )
}

pub fn current_single_instance_name() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("NymLite.exe"));
    single_instance_name_for(&exe)
}

/// Keeps the named mutex handle alive for the lifetime of the process.
pub struct SingleInstanceGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

pub enum Claim {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
}

/// Creates the per-exe named mutex. Returns `AlreadyRunning` when another
/// process already owns it.
#[cfg(windows)]
pub fn claim(exe: &Path) -> Result<Claim, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name = single_instance_name_for(exe);
    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name_w.as_ptr()) };
    if handle.is_null() {
        return Err(format!(
            "could not create single-instance mutex ({})",
            std::io::Error::last_os_error()
        ));
    }
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        unsafe { CloseHandle(handle) };
        Ok(Claim::AlreadyRunning)
    } else {
        Ok(Claim::Acquired(SingleInstanceGuard { handle }))
    }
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
    fn constants_match_legacy_title_and_shell_class() {
        assert_eq!(APP_TITLE, "NymLite");
        assert_eq!(SHELL_WINDOW_CLASS, "NymLiteShellWindow");
    }
}
