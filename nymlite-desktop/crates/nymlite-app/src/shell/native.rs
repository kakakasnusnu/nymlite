//! Small Win32 window helpers that do not belong to tray or persistence.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Extracts the native Windows HWND from eframe's frame. Returns `None` in
/// headless/kittest contexts where no native handle exists.
pub fn hwnd_from_frame(frame: &eframe::Frame) -> Option<isize> {
    let handle = frame.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as isize),
        _ => None,
    }
}

/// Forces the DWM dark title bar and legacy NymLite caption/border colours.
/// Called once on the hidden window before the first painted frame, so there
/// is no light title-bar flash.
pub fn apply_dark_titlebar(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };

    let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    unsafe fn set(hwnd: windows_sys::Win32::Foundation::HWND, attribute: u32, value: u32) {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                &value as *const u32 as *const std::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    unsafe {
        let dark: u32 = 1;
        let result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &dark as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if result < 0 {
            // Windows 10 1809-1903 used attribute 19 for the same flag.
            set(hwnd, 19, 1);
        }
        // COLORREF is 0x00BBGGRR. Surfaces match theme.rs:
        // caption #0f1419, border #242c35, text #e9eef4.
        set(hwnd, DWMWA_CAPTION_COLOR as u32, 0x0019_140f);
        set(hwnd, DWMWA_BORDER_COLOR as u32, 0x0035_2c24);
        set(hwnd, DWMWA_TEXT_COLOR as u32, 0x00f4_eee9);
    }
}

pub fn is_window_visible(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    if hwnd == 0 {
        return false;
    }
    let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 }
}

/// True when the window is currently maximized (`IsZoomed`).
pub fn is_maximized(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
    if hwnd == 0 {
        return false;
    }
    unsafe { IsZoomed(hwnd as windows_sys::Win32::Foundation::HWND) != 0 }
}

/// Applies a persisted physical-pixel rect to the hidden main window before
/// it is shown. The saved size is the client/inner size, so the outer frame is
/// accounted for with the window's current DPI. Returns the DPI used for the
/// frame metrics so a later `WM_DPICHANGED` rescale can be detected/corrected.
pub fn apply_window_geometry(hwnd: isize, state: crate::shell::window_state::WindowState) -> u32 {
    use crate::shell::window_state::{FrameInsets, outer_size_for_client};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };
    if hwnd == 0 {
        return 96;
    }
    let raw = hwnd as windows_sys::Win32::Foundation::HWND;
    unsafe {
        let style = GetWindowLongPtrW(raw, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(raw, GWL_EXSTYLE) as u32;
        let mut dpi = GetDpiForWindow(raw);
        if dpi == 0 {
            dpi = 96;
        }
        let client_width = state.width.max(1);
        let client_height = state.height.max(1);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_width,
            bottom: client_height,
        };
        let adjusted = AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi);
        let insets = if adjusted != 0 {
            FrameInsets {
                left: (-rect.left).max(0),
                top: (-rect.top).max(0),
                right: (rect.right - client_width).max(0),
                bottom: (rect.bottom - client_height).max(0),
            }
        } else {
            FrameInsets::default()
        };
        let (outer_width, outer_height) =
            outer_size_for_client(client_width, client_height, insets);
        SetWindowPos(
            raw,
            std::ptr::null_mut(),
            state.x,
            state.y,
            outer_width,
            outer_height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        dpi
    }
}

/// Current effective DPI of a top-level window (96 when unavailable).
pub fn window_dpi(hwnd: isize) -> u32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    if hwnd == 0 {
        return 96;
    }
    let raw = hwnd as windows_sys::Win32::Foundation::HWND;
    let dpi = unsafe { GetDpiForWindow(raw) };
    if dpi == 0 { 96 } else { dpi }
}

/// Current physical client size in pixels, or `None` if the handle is invalid.
pub fn client_size(hwnd: isize) -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    if hwnd == 0 {
        return None;
    }
    let raw = hwnd as windows_sys::Win32::Foundation::HWND;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { GetClientRect(raw, &mut rect) };
    if ok == 0 {
        None
    } else {
        Some((
            rect.right.saturating_sub(rect.left),
            rect.bottom.saturating_sub(rect.top),
        ))
    }
}

pub fn show_and_focus(hwnd: isize, maximized: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, IsIconic, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, SetForegroundWindow,
        ShowWindow,
    };
    if hwnd == 0 {
        return;
    }
    let raw = hwnd as windows_sys::Win32::Foundation::HWND;
    unsafe {
        if maximized {
            ShowWindow(raw, SW_SHOWMAXIMIZED);
        } else if IsIconic(raw) != 0 {
            ShowWindow(raw, SW_RESTORE);
        } else {
            ShowWindow(raw, SW_SHOW);
        }
        BringWindowToTop(raw);
        SetForegroundWindow(raw);
    }
}

/// Natively hides the window. Used by the tray wake-up path where a native
/// show (issued to restart the event loop while hidden) must be undone
/// immediately; the egui `Visible(false)` command alone can race that show.
pub fn hide_window(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd as windows_sys::Win32::Foundation::HWND, SW_HIDE);
        }
    }
}

/// Runtime window/taskbar icon decoded from the embedded 128 px PNG. The
/// executable resource itself embeds the multi-size `icon.ico` via build.rs.
pub fn window_icon_data() -> eframe::egui::IconData {
    const APP_ICON_PNG: &[u8] = include_bytes!("../assets/shell/app_icon_128.png");
    match decode_png(APP_ICON_PNG) {
        Ok((width, height, rgba)) => eframe::egui::IconData {
            rgba,
            width,
            height,
        },
        Err(_) => eframe::egui::IconData::default(),
    }
}

fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("icon PNG header: {err}"))?;
    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|err| format!("icon PNG decode: {err}"))?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err("window icon PNG must be 8-bit RGBA".to_owned());
    }
    buffer.truncate(info.buffer_size());
    Ok((info.width, info.height, buffer))
}

/// Parses the embedded ICO directory (test/diagnostic helper).
pub fn ico_dimensions(bytes: &[u8]) -> Vec<u16> {
    if bytes.len() < 6 || u16::from_le_bytes([bytes[2], bytes[3]]) != 1 {
        return Vec::new();
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut out = Vec::new();
    for index in 0..count {
        let offset = 6 + index * 16;
        if offset + 16 > bytes.len() {
            break;
        }
        let width = if bytes[offset] == 0 {
            256
        } else {
            bytes[offset] as u16
        };
        let height = if bytes[offset + 1] == 0 {
            256
        } else {
            bytes[offset + 1] as u16
        };
        if width == height {
            out.push(width);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ico_contains_multiple_app_sizes() {
        const ICO: &[u8] = include_bytes!("../assets/shell/icon.ico");
        let sizes = ico_dimensions(ICO);
        assert!(sizes.len() >= 2, "expected multi-size ICO, got {sizes:?}");
        assert!(sizes.contains(&16));
        assert!(sizes.contains(&32));
        assert!(sizes.contains(&48));
        assert!(sizes.contains(&256));
    }

    #[test]
    fn runtime_window_icon_decodes_as_rgba() {
        let icon = window_icon_data();
        assert!(icon.width >= 64);
        assert_eq!(icon.width, icon.height);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}
