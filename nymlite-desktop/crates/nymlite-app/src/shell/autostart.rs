//! "Launch with Windows" via the per-user Run key.
//!
//! The registry access is behind [`RegistryStore`] so read/write/delete and
//! launch-command quoting can be unit-tested without touching the real
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` key. The concrete
//! implementation uses only `advapi32` through `windows-sys`.
//!
//! Cutover / coexistence notes:
//! - The value is named `NymLite` and holds `launch_command(current_exe)`.
//!   Presence alone is not enough: a stored command that no longer matches
//!   the running executable (moved install) is treated as disabled. Toggling
//!   it on rewrites the value with the current executable path.
//! - Command comparison is case-insensitive and slash-normalized (Windows
//!   paths are case-insensitive). The cutover rename from `nymlite-desktop.exe`
//!   to `NymLite.exe` is complete: writes always store the final
//!   `NymLite.exe` command (even when toggled from a legacy-named exe in the
//!   same directory), while reads still accept a stored legacy
//!   `nymlite-desktop.exe` entry in the same directory as enabled-with-note
//!   ([`LaunchEntryMatch::LegacyNymLiteDesktopExe`]) until the user toggles
//!   autostart off/on or the entry is rewritten.
//! - The legacy Tauri app's `tauri_plugin_autostart` may have created its own
//!   Run value (under a different name/app identifier). We deliberately do not
//!   inspect or delete that value; it can coexist as a duplicate startup entry
//!   until the legacy app is uninstalled or its own autostart setting is turned
//!   off, and we never touch other Run values.

use std::path::{Path, PathBuf};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "NymLite";
/// Final cutover binary name written to the Run value.
pub const EXE_NAME: &str = "NymLite.exe";
/// Pre-cutover binary name still accepted as a same-directory read alias.
pub const LEGACY_EXE_NAME: &str = "nymlite-desktop.exe";

/// Minimal registry seam used by the autostart helpers.
pub trait RegistryStore {
    fn read(&self, key: &str, value: &str) -> Result<Option<String>, String>;
    fn write(&self, key: &str, value: &str, data: &str) -> Result<(), String>;
    fn delete(&self, key: &str, value: &str) -> Result<(), String>;
}

/// Command stored in the Run value. Quoted so paths with spaces work.
pub fn launch_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Which executable name/path the stored Run value matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchEntryMatch {
    /// No value, an empty/garbage value, or a stale path unrelated to the
    /// running executable.
    Disabled,
    /// Stored command matches the running executable path exactly (ignoring
    /// case and slash direction).
    CurrentExe,
    /// Running `nymlite-desktop.exe` and the stored entry already points at
    /// the final cutover name `NymLite.exe` in the same directory.
    FutureNymLiteExe,
    /// Running the renamed `NymLite.exe` and the stored entry still points at
    /// the legacy `nymlite-desktop.exe` in the same directory.
    LegacyNymLiteDesktopExe,
}

impl LaunchEntryMatch {
    pub fn is_enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::CurrentExe => "enabled (current exe)",
            Self::FutureNymLiteExe => "enabled (NymLite.exe entry)",
            Self::LegacyNymLiteDesktopExe => {
                "enabled (legacy nymlite-desktop.exe entry; toggle to rewrite as NymLite.exe)"
            }
        }
    }
}

/// Reports whether and how the Run entry matches `exe`. Apart from the exact
/// current path, the two cutover filenames (`nymlite-desktop.exe` and
/// `NymLite.exe`) are accepted as aliases in the same directory and reported
/// distinctly via [`LaunchEntryMatch`].
pub fn match_launch_entry_with(
    store: &dyn RegistryStore,
    exe: &Path,
) -> Result<LaunchEntryMatch, String> {
    let Some(stored) = store.read(RUN_KEY, RUN_VALUE)? else {
        return Ok(LaunchEntryMatch::Disabled);
    };
    if commands_match(&stored, &launch_command(exe)) {
        return Ok(LaunchEntryMatch::CurrentExe);
    }
    if let Some((alias, is_future)) = cutover_alias_path(exe) {
        if commands_match(&stored, &launch_command(&alias)) {
            return Ok(if is_future {
                LaunchEntryMatch::FutureNymLiteExe
            } else {
                LaunchEntryMatch::LegacyNymLiteDesktopExe
            });
        }
    }
    Ok(LaunchEntryMatch::Disabled)
}

/// Reads whether the Run entry points at `exe`. A missing value, an empty
/// value, or a stale command for another path is reported as disabled.
pub fn is_enabled_with(store: &dyn RegistryStore, exe: &Path) -> Result<bool, String> {
    Ok(match_launch_entry_with(store, exe)?.is_enabled())
}

fn cutover_alias_path(exe: &Path) -> Option<(PathBuf, bool)> {
    let file_name = exe.file_name()?.to_str()?;
    let parent = exe.parent()?;
    if file_name.eq_ignore_ascii_case(LEGACY_EXE_NAME) {
        Some((parent.join(EXE_NAME), true))
    } else if file_name.eq_ignore_ascii_case(EXE_NAME) {
        Some((parent.join(LEGACY_EXE_NAME), false))
    } else {
        None
    }
}

/// Writes always target the final `NymLite.exe` name: a legacy-named exe in
/// the same directory is canonicalized to its renamed sibling.
fn write_path_for(exe: &Path) -> PathBuf {
    let Some(file_name) = exe.file_name().and_then(|name| name.to_str()) else {
        return exe.to_path_buf();
    };
    let Some(parent) = exe.parent() else {
        return exe.to_path_buf();
    };
    if file_name.eq_ignore_ascii_case(LEGACY_EXE_NAME) {
        parent.join(EXE_NAME)
    } else {
        exe.to_path_buf()
    }
}

fn normalize_command(command: &str) -> String {
    command.trim().replace('/', "\\").to_lowercase()
}

fn commands_match(stored: &str, expected: &str) -> bool {
    normalize_command(stored) == normalize_command(expected)
}

/// Enables the Run entry for `exe` (canonicalized to `NymLite.exe` when a
/// legacy cutover filename is passed), or removes it when disabled.
pub fn set_enabled_with(
    store: &dyn RegistryStore,
    exe: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        store.write(RUN_KEY, RUN_VALUE, &launch_command(&write_path_for(exe)))
    } else {
        store.delete(RUN_KEY, RUN_VALUE)
    }
}

/// Real per-user registry (`HKCU`), always 64-bit view.
pub struct WinRegistryStore;

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
impl RegistryStore for WinRegistryStore {
    fn read(&self, key: &str, value: &str) -> Result<Option<String>, String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_WOW64_64KEY, REG_SZ, REG_VALUE_TYPE,
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
        };

        let key_w = wide_null(key);
        let value_w = wide_null(value);
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_WOW64_64KEY,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(format!("open autostart key failed ({status})"));
        }

        let mut kind: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            unsafe { RegCloseKey(hkey) };
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            unsafe { RegCloseKey(hkey) };
            return Err(format!("query autostart value failed ({status})"));
        }
        if kind != REG_SZ || size == 0 {
            unsafe { RegCloseKey(hkey) };
            return Ok(None);
        }

        let mut bytes = vec![0u8; size as usize];
        let mut size = size;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                std::ptr::null(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut size,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if status != ERROR_SUCCESS {
            return Err(format!("read autostart value failed ({status})"));
        }
        let units: Vec<u16> = bytes[..size as usize]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect();
        Ok(Some(String::from_utf16_lossy(&units)))
    }

    fn write(&self, key: &str, value: &str, data: &str) -> Result<(), String> {
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_OPTION_NON_VOLATILE,
            REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW,
        };

        let key_w = wide_null(key);
        let value_w = wide_null(value);
        let data_w = wide_null(data);
        let mut hkey: HKEY = std::ptr::null_mut();
        let mut disposition = 0u32;
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut hkey,
                &mut disposition,
            )
        };
        if status != 0 {
            return Err(format!("open autostart key for write failed ({status})"));
        }
        let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
        let status = unsafe {
            RegSetValueExW(
                hkey,
                value_w.as_ptr(),
                0,
                REG_SZ,
                data_w.as_ptr() as *const u8,
                byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if status != 0 {
            return Err(format!("write autostart value failed ({status})"));
        }
        Ok(())
    }

    fn delete(&self, key: &str, value: &str) -> Result<(), String> {
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WOW64_64KEY, RegCloseKey, RegDeleteValueW,
            RegOpenKeyExW,
        };

        let key_w = wide_null(key);
        let value_w = wide_null(value);
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                0,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                &mut hkey,
            )
        };
        if status == 2 {
            // ERROR_FILE_NOT_FOUND: nothing to remove.
            return Ok(());
        }
        if status != 0 {
            return Err(format!("open autostart key for delete failed ({status})"));
        }
        let status = unsafe { RegDeleteValueW(hkey, value_w.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        if status == 0 || status == 2 {
            Ok(())
        } else {
            Err(format!("delete autostart value failed ({status})"))
        }
    }
}

#[cfg(not(windows))]
impl RegistryStore for WinRegistryStore {
    fn read(&self, _key: &str, _value: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn write(&self, _key: &str, _value: &str, _data: &str) -> Result<(), String> {
        Err("Windows registry is unavailable".to_owned())
    }

    fn delete(&self, _key: &str, _value: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Reads the real Run entry and reports how it matches the current executable.
pub fn is_launch_enabled() -> Result<LaunchEntryMatch, String> {
    let exe = std::env::current_exe().map_err(|e| format!("locate NymLite executable: {e}"))?;
    match_launch_entry_with(&WinRegistryStore, &exe)
}

/// Writes or removes the real Run entry using the current executable path.
pub fn set_launch_enabled(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("locate NymLite executable: {e}"))?;
    set_enabled_with(&WinRegistryStore, &exe, enabled)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;

    #[derive(Default)]
    struct MockRegistry {
        values: RefCell<HashMap<(String, String), String>>,
        fail_write: bool,
    }

    impl RegistryStore for MockRegistry {
        fn read(&self, key: &str, value: &str) -> Result<Option<String>, String> {
            Ok(self
                .values
                .borrow()
                .get(&(key.to_owned(), value.to_owned()))
                .cloned())
        }

        fn write(&self, key: &str, value: &str, data: &str) -> Result<(), String> {
            if self.fail_write {
                return Err("write denied".to_owned());
            }
            self.values
                .borrow_mut()
                .insert((key.to_owned(), value.to_owned()), data.to_owned());
            Ok(())
        }

        fn delete(&self, key: &str, value: &str) -> Result<(), String> {
            self.values
                .borrow_mut()
                .remove(&(key.to_owned(), value.to_owned()));
            Ok(())
        }
    }

    #[test]
    fn launch_command_quotes_spaces_and_enable_roundtrips() {
        let exe = PathBuf::from(r"C:\Program Files\NymLite\NymLite.exe");
        assert_eq!(
            launch_command(&exe),
            r#""C:\Program Files\NymLite\NymLite.exe""#
        );

        let registry = MockRegistry::default();
        assert!(!is_enabled_with(&registry, &exe).unwrap());
        set_enabled_with(&registry, &exe, true).unwrap();
        assert!(is_enabled_with(&registry, &exe).unwrap());
        assert_eq!(
            registry.read(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(r#""C:\Program Files\NymLite\NymLite.exe""#)
        );

        set_enabled_with(&registry, &exe, false).unwrap();
        assert!(!is_enabled_with(&registry, &exe).unwrap());
        assert_eq!(registry.read(RUN_KEY, RUN_VALUE).unwrap(), None);
    }

    #[test]
    fn stale_or_unrelated_run_command_reads_as_disabled() {
        let old_exe = PathBuf::from(r"C:\Program Files\NymLite\NymLite.exe");
        let new_exe = PathBuf::from(r"C:\Program Files\NymLite\NymLite-2026.exe");
        let registry = MockRegistry::default();
        set_enabled_with(&registry, &old_exe, true).unwrap();
        assert!(is_enabled_with(&registry, &old_exe).unwrap());
        // Renamed/moved executable: stale stored command is off until toggled.
        assert!(!is_enabled_with(&registry, &new_exe).unwrap());

        // Empty/garbage values are also off.
        for value in ["", "   ", "not-a-quoted-command"] {
            registry.write(RUN_KEY, RUN_VALUE, value).unwrap();
            assert!(!is_enabled_with(&registry, &old_exe).unwrap());
        }

        // Turning it on rewrites the stale command in place.
        set_enabled_with(&registry, &new_exe, true).unwrap();
        assert!(is_enabled_with(&registry, &new_exe).unwrap());
        assert_eq!(
            registry.read(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(r#""C:\Program Files\NymLite\NymLite-2026.exe""#)
        );
    }

    #[test]
    fn casing_variants_read_enabled_and_stale_path_reads_disabled() {
        let exe = PathBuf::from(r"C:\Program Files\NymLite\nymlite-desktop.exe");
        let renamed = PathBuf::from(r"C:\Program Files\NymLite\NymLite.exe");
        let registry = MockRegistry::default();

        // Casing and slash-direction variants of the current exe still match.
        for stored in [
            r#""c:\program files\nymlite\NYMLITE-DESKTOP.EXE""#,
            r#""C:/Program Files/NymLite/nymlite-desktop.exe""#,
            "  \"C:\\Program Files\\NymLite\\NymLite-Desktop.exe\"  ",
        ] {
            registry.write(RUN_KEY, RUN_VALUE, stored).unwrap();
            assert!(
                is_enabled_with(&registry, &exe).unwrap(),
                "should match {stored:?}"
            );
            assert_eq!(
                match_launch_entry_with(&registry, &exe).unwrap(),
                LaunchEntryMatch::CurrentExe
            );
        }

        // The future cutover name in the same directory is accepted and
        // distinguished from the exact current-exe match.
        registry
            .write(
                RUN_KEY,
                RUN_VALUE,
                r#""C:\Program Files\NymLite\NymLite.exe""#,
            )
            .unwrap();
        assert_eq!(
            match_launch_entry_with(&registry, &exe).unwrap(),
            LaunchEntryMatch::FutureNymLiteExe
        );
        assert_eq!(
            match_launch_entry_with(&registry, &renamed).unwrap(),
            LaunchEntryMatch::CurrentExe
        );

        // After the rename, a stale legacy-name entry in the same directory is
        // still accepted but reported as the legacy entry to update.
        registry
            .write(
                RUN_KEY,
                RUN_VALUE,
                r#""C:\Program Files\NymLite\nymlite-desktop.exe""#,
            )
            .unwrap();
        assert_eq!(
            match_launch_entry_with(&registry, &renamed).unwrap(),
            LaunchEntryMatch::LegacyNymLiteDesktopExe
        );
        assert!(
            LaunchEntryMatch::LegacyNymLiteDesktopExe
                .label()
                .contains("legacy nymlite-desktop.exe")
        );

        // A moved/stale directory is disabled.
        registry
            .write(
                RUN_KEY,
                RUN_VALUE,
                r#""C:\Old\NymLite\nymlite-desktop.exe""#,
            )
            .unwrap();
        assert_eq!(
            match_launch_entry_with(&registry, &exe).unwrap(),
            LaunchEntryMatch::Disabled
        );
        assert!(!is_enabled_with(&registry, &exe).unwrap());
        assert!(!LaunchEntryMatch::Disabled.is_enabled());
        assert!(LaunchEntryMatch::FutureNymLiteExe.is_enabled());
        assert!(
            LaunchEntryMatch::FutureNymLiteExe
                .label()
                .contains("NymLite.exe")
        );
    }

    #[test]
    fn enabling_autostart_writes_final_nym_lite_exe_name() {
        let legacy = PathBuf::from(r"C:\Program Files\NymLite\nymlite-desktop.exe");
        let renamed = PathBuf::from(r"C:\Program Files\NymLite\NymLite.exe");
        let registry = MockRegistry::default();

        // Even if toggled from a legacy-named binary, the Run value is
        // rewritten to the final NymLite.exe command.
        set_enabled_with(&registry, &legacy, true).unwrap();
        assert_eq!(
            registry.read(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(r#""C:\Program Files\NymLite\NymLite.exe""#)
        );
        assert_eq!(
            match_launch_entry_with(&registry, &renamed).unwrap(),
            LaunchEntryMatch::CurrentExe
        );
        assert_eq!(
            match_launch_entry_with(&registry, &legacy).unwrap(),
            LaunchEntryMatch::FutureNymLiteExe
        );
        assert_eq!(EXE_NAME, "NymLite.exe");
        assert_eq!(LEGACY_EXE_NAME, "nymlite-desktop.exe");
    }

    #[test]
    fn legacy_tauri_autostart_value_is_not_touched() {
        let exe = PathBuf::from(r"C:\Program Files\NymLite\NymLite.exe");
        let registry = MockRegistry::default();
        // A legacy Tauri plugin-owned Run value lives beside our `NymLite`
        // value; enabling/disabling ours must not remove it.
        registry
            .write(
                RUN_KEY,
                "tauri_plugin_autostart",
                r#""C:\Legacy\NymLite.exe""#,
            )
            .unwrap();
        set_enabled_with(&registry, &exe, true).unwrap();
        set_enabled_with(&registry, &exe, false).unwrap();
        assert_eq!(
            registry
                .read(RUN_KEY, "tauri_plugin_autostart")
                .unwrap()
                .as_deref(),
            Some(r#""C:\Legacy\NymLite.exe""#)
        );
        assert_eq!(registry.read(RUN_KEY, RUN_VALUE).unwrap(), None);
    }

    #[test]
    fn registry_errors_propagate() {
        let registry = MockRegistry {
            fail_write: true,
            ..Default::default()
        };
        assert_eq!(
            set_enabled_with(&registry, Path::new("C:\\NymLite.exe"), true).unwrap_err(),
            "write denied"
        );
    }

    #[test]
    fn run_key_matches_windows_per_user_location() {
        assert_eq!(RUN_KEY, r"Software\Microsoft\Windows\CurrentVersion\Run");
        assert_eq!(RUN_VALUE, "NymLite");
    }
}
