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
//!   the running executable (moved install, or the release rename to
//!   `NymLite.exe`) is treated as disabled. Toggling it on rewrites the value
//!   with the current executable path.
//! - The legacy Tauri app's `tauri_plugin_autostart` may have created its own
//!   Run value (under a different name/app identifier). We deliberately do not
//!   inspect or delete that value; it can coexist as a duplicate startup entry
//!   until the legacy app is uninstalled or its own autostart setting is turned
//!   off, and we never touch other Run values.

use std::path::Path;

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "NymLite";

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

/// Reads whether the Run entry points at `exe`. A missing value, an empty
/// value, or a stale command for another path/rename is reported as disabled.
pub fn is_enabled_with(store: &dyn RegistryStore, exe: &Path) -> Result<bool, String> {
    let expected = launch_command(exe);
    Ok(store
        .read(RUN_KEY, RUN_VALUE)?
        .is_some_and(|value| commands_match(&value, &expected)))
}

fn commands_match(stored: &str, expected: &str) -> bool {
    stored.trim() == expected
}

/// Enables the Run entry for `exe`, or removes it when disabled.
pub fn set_enabled_with(
    store: &dyn RegistryStore,
    exe: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        store.write(RUN_KEY, RUN_VALUE, &launch_command(exe))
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

/// Reads the real Run entry and checks it against the current executable.
pub fn is_launch_enabled() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("locate NymLite executable: {e}"))?;
    is_enabled_with(&WinRegistryStore, &exe)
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
