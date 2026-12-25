//! Window geometry persistence and monitor clamping.
//!
//! Pure validation/clamping helpers live in this module so they can be unit
//! tested without a display. Geometry is stored in physical pixels in the
//! Windows virtual-desktop coordinate space (the same space as per-monitor
//! DPI-aware `GetMonitorInfo` work areas), so mixed-DPI monitor layouts share
//! one coordinate space. The file format is deliberately tiny and
//! dependency-free (`key=value` lines under `%APPDATA%/NymLite`):
//!
//! ```text
//! version=1
//! x=100
//! y=80
//! width=1120
//! height=740
//! maximized=0
//! tray_hint_shown=0
//! ```

use std::fs;
use std::path::PathBuf;

/// Legacy NymLite defaults (`nym-vpn-app/src-tauri/src/window.rs`), in
/// logical points at 96 DPI.
pub const DEFAULT_WIDTH: i32 = 1120;
pub const DEFAULT_HEIGHT: i32 = 740;
pub const MIN_WIDTH: i32 = 940;
pub const MIN_HEIGHT: i32 = 620;
pub const MAX_WIDTH: i32 = 1680;
pub const MAX_HEIGHT: i32 = 1150;

/// Anything farther out than a million pixels is corrupt data.
const MAX_ABS_COORD: u32 = 1_000_000;
const MAX_DIMENSION: i32 = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    /// Outer top-left in physical virtual-desktop pixels.
    pub x: i32,
    /// Outer top-left in physical virtual-desktop pixels.
    pub y: i32,
    /// Inner/client width in physical pixels.
    pub width: i32,
    /// Inner/client height in physical pixels.
    pub height: i32,
    pub maximized: bool,
}

impl WindowState {
    pub fn default_centered() -> Self {
        Self {
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            maximized: false,
        }
    }
}

/// One monitor's usable work area in physical virtual-desktop pixels, plus
/// its effective DPI. `x`/`y` are the top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Effective DPI (`96` = 100%, `144` = 150%, ...).
    pub dpi: u32,
    pub primary: bool,
}

impl MonitorArea {
    fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// Logical-point scale factor for this monitor's effective DPI.
    pub fn scale(self) -> f32 {
        if self.dpi == 0 {
            1.0
        } else {
            self.dpi as f32 / 96.0
        }
    }

    fn intersection_area(self, state: WindowState) -> i64 {
        let left = self.x.max(state.x) as i64;
        let top = self.y.max(state.y) as i64;
        let right = self.right().min(state.x.saturating_add(state.width)) as i64;
        let bottom = self.bottom().min(state.y.saturating_add(state.height)) as i64;
        if right > left && bottom > top {
            (right - left) * (bottom - top)
        } else {
            0
        }
    }
}

/// Non-client window frame insets in physical pixels at a given DPI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Converts a physical client size to the physical outer window size using
/// frame insets measured at the target window DPI. The client size itself is
/// never scaled here: persisted geometry is in physical pixels.
pub fn outer_size_for_client(
    client_width: i32,
    client_height: i32,
    insets: FrameInsets,
) -> (i32, i32) {
    let client_width = client_width.max(1);
    let client_height = client_height.max(1);
    let width = client_width
        .saturating_add(insets.left.max(0))
        .saturating_add(insets.right.max(0));
    let height = client_height
        .saturating_add(insets.top.max(0))
        .saturating_add(insets.bottom.max(0));
    (width.max(1), height.max(1))
}

/// Physical size bounds for a monitor at `scale` (logical legacy min/max
/// converted to physical pixels).
fn size_bounds(scale: f32) -> (i32, i32, i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let min_w = ((MIN_WIDTH as f32) * scale).round() as i32;
    let min_h = ((MIN_HEIGHT as f32) * scale).round() as i32;
    let max_w = ((MAX_WIDTH as f32) * scale).round() as i32;
    let max_h = ((MAX_HEIGHT as f32) * scale).round() as i32;
    (min_w, min_h, max_w.max(min_w), max_h.max(min_h))
}

fn clamp_size(width: i32, height: i32, scale: f32) -> (i32, i32) {
    let (min_w, min_h, max_w, max_h) = size_bounds(scale);
    (width.clamp(min_w, max_w), height.clamp(min_h, max_h))
}

/// Basic integrity check for values read from disk. Plausible-but-offscreen
/// rects are accepted and moved on-screen by [`clamp_window_state`]; negative
/// dimensions and absurd coordinates are rejected as corrupt. Uses
/// `unsigned_abs` so even `i32::MIN` from a corrupt file is safe.
pub fn validate_window_state(state: WindowState) -> bool {
    state.width > 0
        && state.height > 0
        && state.width <= MAX_DIMENSION
        && state.height <= MAX_DIMENSION
        && state.x.unsigned_abs() <= MAX_ABS_COORD
        && state.y.unsigned_abs() <= MAX_ABS_COORD
}

/// Clamps a rect to the minimum/maximum legacy sizes (scaled by the target
/// monitor's DPI) and onto a visible monitor work area. All geometry is in
/// physical pixels. If `monitors` is empty the size is still clamped at 96 DPI
/// and the position left untouched (there is nothing to clamp against).
pub fn clamp_window_state(state: WindowState, monitors: &[MonitorArea]) -> WindowState {
    if monitors.is_empty() {
        let (width, height) = clamp_size(state.width, state.height, 1.0);
        let candidate = WindowState {
            x: state.x.clamp(-(MAX_ABS_COORD as i32), MAX_ABS_COORD as i32),
            y: state.y.clamp(-(MAX_ABS_COORD as i32), MAX_ABS_COORD as i32),
            width,
            height,
            maximized: state.maximized,
        };
        let maximized = candidate.maximized && validate_window_state(candidate);
        return WindowState {
            maximized,
            ..candidate
        };
    }

    let raw = WindowState {
        width: state.width.max(1),
        height: state.height.max(1),
        maximized: state.maximized,
        ..state
    };
    let best = monitors
        .iter()
        .copied()
        .max_by_key(|monitor| monitor.intersection_area(raw));
    let primary = monitors
        .iter()
        .copied()
        .find(|monitor| monitor.primary)
        .unwrap_or(monitors[0]);
    let had_overlap = best.is_some_and(|monitor| monitor.intersection_area(raw) > 0);
    let monitor = if had_overlap {
        best.unwrap_or(primary)
    } else {
        primary
    };
    let scale = monitor.scale();
    let (min_w, min_h, max_w, max_h) = size_bounds(scale);

    let (mut width, mut height) = clamp_size(state.width, state.height, scale);
    // Keep the legacy minimum size even on small remote/virtual displays,
    // but never grow past the monitor when the user asked for a larger size.
    width = width.min(monitor.width.max(min_w));
    height = height.min(monitor.height.max(min_h));
    width = width.max(min_w).min(max_w);
    height = height.max(min_h).min(max_h);

    let (x, y) = if !had_overlap {
        let x = monitor.x + (monitor.width - width).max(0) / 2;
        let y = monitor.y + (monitor.height - height).max(0) / 2;
        (x, y)
    } else {
        let max_x = monitor.right().saturating_sub(width).max(monitor.x);
        let max_y = monitor.bottom().saturating_sub(height).max(monitor.y);
        (
            state.x.clamp(monitor.x, max_x),
            state.y.clamp(monitor.y, max_y),
        )
    };

    let mut maximized = state.maximized;
    let candidate = WindowState {
        x,
        y,
        width,
        height,
        maximized,
    };
    // Preserve `maximized` only when the restored state is sane.
    if maximized && !validate_window_state(candidate) {
        maximized = false;
    }

    WindowState {
        x: candidate.x,
        y: candidate.y,
        width: candidate.width,
        height: candidate.height,
        maximized,
    }
}

/// Optimal startup geometry: sized to the primary monitor's work area
/// (about 72% of its width and 82% of its height, clamped to the legacy
/// logical min/max at that monitor's DPI) and centered on it. Frame insets
/// (~16x39 logical px) plus an 8-logical-px margin per side are accounted
/// for, so the outer window never overflows the work area; on a work area
/// smaller than the legacy minimum the window shrinks to fit instead.
pub fn default_window_state(monitors: &[MonitorArea]) -> WindowState {
    let mut state = WindowState::default_centered();
    if let Some(monitor) = monitors
        .iter()
        .copied()
        .find(|m| m.primary)
        .or_else(|| monitors.first().copied())
    {
        let scale = monitor.scale();
        let (min_w, min_h, max_w, max_h) = size_bounds(scale);
        let frame_w = (16.0 * scale).round() as i32;
        let frame_h = (39.0 * scale).round() as i32;
        let margin_w = (8.0 * scale).round() as i32;
        let margin_h = (8.0 * scale).round() as i32;
        let avail_w = (monitor.width - frame_w - 2 * margin_w).max(1);
        let avail_h = (monitor.height - frame_h - 2 * margin_h).max(1);
        let preferred_w = ((monitor.width as f32 * 0.72).round() as i32).clamp(min_w, max_w);
        let preferred_h = ((monitor.height as f32 * 0.82).round() as i32).clamp(min_h, max_h);
        state.width = preferred_w.min(avail_w);
        state.height = preferred_h.min(avail_h);
        let outer_w = state.width + frame_w;
        let outer_h = state.height + frame_h;
        state.x = monitor.x + (monitor.width - outer_w).max(0) / 2;
        state.y = monitor.y + (monitor.height - outer_h).max(0) / 2;
    }
    state
}

/// Converts egui/winit logical-point viewport rects (relative to the window's
/// own current monitor scale) into physical pixels.
pub fn physical_window_state(
    outer_min_x: f32,
    outer_min_y: f32,
    inner_width: f32,
    inner_height: f32,
    pixels_per_point: f32,
    maximized: bool,
) -> Option<WindowState> {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return None;
    }
    let values = [
        outer_min_x * pixels_per_point,
        outer_min_y * pixels_per_point,
        inner_width * pixels_per_point,
        inner_height * pixels_per_point,
    ];
    if values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    Some(WindowState {
        x: values[0].round() as i32,
        y: values[1].round() as i32,
        width: values[2].round() as i32,
        height: values[3].round() as i32,
        maximized,
    })
}

/// Everything persisted under `%APPDATA%/NymLite/shell-state.ini`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PersistedState {
    pub window: Option<WindowState>,
    pub tray_hint_shown: bool,
}

impl PersistedState {
    pub fn encode(&self) -> String {
        let mut out = String::from("version=1\n");
        if let Some(w) = self.window {
            out.push_str(&format!("x={}\n", w.x));
            out.push_str(&format!("y={}\n", w.y));
            out.push_str(&format!("width={}\n", w.width));
            out.push_str(&format!("height={}\n", w.height));
            out.push_str(&format!("maximized={}\n", u8::from(w.maximized)));
        }
        out.push_str(&format!(
            "tray_hint_shown={}\n",
            u8::from(self.tray_hint_shown)
        ));
        out
    }
}

/// Parses the small state file. Unknown keys and malformed lines are ignored;
/// malformed window fields simply drop the saved window rect while keeping the
/// tray hint flag. Never panics on arbitrary file contents.
pub fn parse_persisted(text: &str) -> PersistedState {
    let mut x: Option<i32> = None;
    let mut y: Option<i32> = None;
    let mut width: Option<i32> = None;
    let mut height: Option<i32> = None;
    let mut maximized = false;
    let mut tray_hint_shown = false;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "x" => x = value.parse().ok(),
            "y" => y = value.parse().ok(),
            "width" => width = value.parse().ok(),
            "height" => height = value.parse().ok(),
            "maximized" => maximized = matches!(value, "1" | "true" | "TRUE"),
            "tray_hint_shown" => tray_hint_shown = matches!(value, "1" | "true" | "TRUE"),
            _ => {}
        }
    }

    let window = match (x, y, width, height) {
        (Some(x), Some(y), Some(width), Some(height)) => {
            let candidate = WindowState {
                x,
                y,
                width,
                height,
                maximized,
            };
            validate_window_state(candidate).then_some(candidate)
        }
        _ => None,
    };

    PersistedState {
        window,
        tray_hint_shown,
    }
}

/// Decision for the shell's close button: hidden to tray unless the app is
/// explicitly quitting. The first hide also shows the one-time tray hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosePolicy {
    pub hide: bool,
    pub show_hint: bool,
}

pub fn close_window_decision(
    allow_close: bool,
    tray_active: bool,
    hint_shown: bool,
) -> Option<ClosePolicy> {
    if allow_close || !tray_active {
        return None;
    }
    Some(ClosePolicy {
        hide: true,
        show_hint: !hint_shown,
    })
}

/// `%APPDATA%/NymLite`, falling back to the temp directory if APPDATA is
/// missing (tests/CI).
pub fn data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(std::env::temp_dir)
        .join("NymLite")
}

pub fn state_file_path() -> PathBuf {
    data_dir().join("shell-state.ini")
}

pub fn load_persisted() -> PersistedState {
    let path = state_file_path();
    match fs::read_to_string(&path) {
        Ok(text) => parse_persisted(&text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PersistedState::default(),
        Err(_) => PersistedState::default(),
    }
}

pub fn save_persisted(state: &PersistedState) -> Result<(), String> {
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create data dir: {e}"))?;
    }
    fs::write(&path, state.encode()).map_err(|e| format!("write shell state: {e}"))
}

/// Opts the process into per-monitor DPI awareness before any native geometry
/// is queried (winit sets the same context later when creating the event
/// loop, but monitor persistence runs before that).
pub fn ensure_dpi_awareness() {
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn system_dpi() -> u32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 96 } else { dpi }
}

/// Enumerates monitor work areas in physical virtual-desktop pixels. Every
/// monitor is reported in the same coordinate space (no per-monitor division),
/// matching per-monitor DPI-aware `GetMonitorInfo` rectangles. Falls back to
/// an empty list if enumeration fails.
pub fn enumerate_monitors_physical() -> Vec<MonitorArea> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

    unsafe extern "system" fn callback(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> windows_sys::core::BOOL {
        let monitors = unsafe { &mut *(data as *mut Vec<MonitorArea>) };
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            let dpi =
                if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
                    == 0
                    && dpi_x > 0
                {
                    dpi_x
                } else {
                    system_dpi()
                };
            monitors.push(MonitorArea {
                x: info.rcWork.left,
                y: info.rcWork.top,
                width: info.rcWork.right.saturating_sub(info.rcWork.left),
                height: info.rcWork.bottom.saturating_sub(info.rcWork.top),
                dpi,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        1
    }

    let mut monitors: Vec<MonitorArea> = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(callback),
            &mut monitors as *mut _ as LPARAM,
        )
    };
    if ok == 0 {
        return Vec::new();
    }
    monitors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(x: i32, y: i32, width: i32, height: i32, primary: bool) -> MonitorArea {
        MonitorArea {
            x,
            y,
            width,
            height,
            dpi: 96,
            primary,
        }
    }

    fn monitor_dpi(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        dpi: u32,
        primary: bool,
    ) -> MonitorArea {
        MonitorArea {
            x,
            y,
            width,
            height,
            dpi,
            primary,
        }
    }

    fn state(x: i32, y: i32, width: i32, height: i32) -> WindowState {
        WindowState {
            x,
            y,
            width,
            height,
            maximized: false,
        }
    }

    #[test]
    fn persisted_roundtrip_and_validation() {
        let state = PersistedState {
            window: Some(WindowState {
                x: -120,
                y: 48,
                width: 1120,
                height: 740,
                maximized: true,
            }),
            tray_hint_shown: true,
        };
        let encoded = state.encode();
        let parsed = parse_persisted(&encoded);
        assert_eq!(parsed, state);

        // Malformed/partial data keeps the hint flag but drops the bad rect.
        let parsed =
            parse_persisted("version=1\nx=oops\ny=20\nwidth=0\nheight=-4\ntray_hint_shown=1\njunk");
        assert_eq!(parsed.window, None);
        assert!(parsed.tray_hint_shown);

        let parsed = parse_persisted("x=1\ny=2\nwidth=940\nheight=620\nmaximized=1\n");
        assert_eq!(
            parsed.window,
            Some(WindowState {
                x: 1,
                y: 2,
                width: 940,
                height: 620,
                maximized: true
            })
        );
    }

    #[test]
    fn corrupt_i32_min_geometry_is_rejected_without_panicking() {
        let parsed =
            parse_persisted("version=1\nx=-2147483648\ny=-2147483648\nwidth=1120\nheight=740\n");
        assert_eq!(parsed.window, None);
        assert!(!validate_window_state(state(i32::MIN, 0, 1120, 740)));
        assert!(!validate_window_state(state(0, i32::MIN, 1120, 740)));
        assert!(!validate_window_state(state(i32::MIN, i32::MIN, 1120, 740)));

        // Clamping also stays safe on minimum-value coordinates.
        let clamped = clamp_window_state(
            state(i32::MIN, i32::MIN, 1120, 740),
            &[monitor(0, 0, 1920, 1040, true)],
        );
        assert!(validate_window_state(clamped));
        assert!(clamped.x >= 0 && clamped.y >= 0);
    }

    #[test]
    fn validates_and_clamps_size_bounds_and_position() {
        // Size below minimum grows; size above max shrinks.
        let monitors = [monitor(0, 0, 2560, 1400, true)];
        let small = clamp_window_state(state(100, 100, 300, 200), &monitors);
        assert_eq!((small.width, small.height), (MIN_WIDTH, MIN_HEIGHT));
        let large = clamp_window_state(state(100, 100, 9000, 9000), &monitors);
        assert_eq!((large.width, large.height), (MAX_WIDTH, MAX_HEIGHT));

        // An off-screen position is centered on the primary monitor.
        let offscreen = clamp_window_state(state(5000, 5000, 1120, 740), &monitors);
        assert_eq!(offscreen.x, (2560 - 1120) / 2);
        assert_eq!(offscreen.y, (1400 - 740) / 2);

        // Windows that straddle monitors snap fully into the larger overlap.
        let monitors = [
            monitor(0, 0, 1920, 1040, true),
            monitor(1920, 0, 1920, 1040, false),
        ];
        let straddle = clamp_window_state(state(1800, 100, 1120, 740), &monitors);
        assert!(straddle.x >= 1920);
        assert!(straddle.x + straddle.width <= 3840);

        // Invalid raw rects are rejected before clamping.
        assert!(!validate_window_state(state(0, 0, 0, 740)));
        assert!(!validate_window_state(state(0, 0, 1120, -1)));
        assert!(!validate_window_state(state(2_000_000, 0, 1120, 740)));
    }

    #[test]
    fn mixed_dpi_monitors_share_physical_coordinate_space() {
        // 100% primary at 0..1920 and 200% secondary starting at physical
        // x=1920. Dividing each monitor by its own scale would overlap them;
        // physical coordinates keep them side by side.
        let monitors = [
            monitor_dpi(0, 0, 1920, 1040, 96, true),
            monitor_dpi(1920, 0, 3840, 2160, 192, false),
        ];
        // A 1120x740 logical window at 200% is 2240x1480 physical pixels.
        let restored = state(5500, 100, 2240, 1480);
        let clamped = clamp_window_state(restored, &monitors);
        assert_eq!(clamped.width, 2240);
        assert_eq!(clamped.height, 1480);
        // Clamped into the secondary monitor's physical work area.
        assert_eq!(clamped.x, 1920 + 3840 - 2240);
        assert!(clamped.x >= 1920);
        assert!(clamped.x + clamped.width <= 1920 + 3840);
        assert!(clamped.y >= 0);
        assert!(clamped.y + clamped.height <= 2160);

        // The primary monitor still uses 96-DPI physical bounds.
        let small = clamp_window_state(state(100, 100, 300, 200), &monitors);
        assert_eq!((small.width, small.height), (MIN_WIDTH, MIN_HEIGHT));
        let high_dpi = clamp_window_state(state(3000, 100, 300, 200), &monitors);
        assert_eq!(
            (high_dpi.width, high_dpi.height),
            (MIN_WIDTH * 2, MIN_HEIGHT * 2)
        );

        // Optimal size: ~72% x ~82% of the 1920x1040 primary work area,
        // centered accounting for the ~16x39 frame.
        let default = default_window_state(&monitors);
        assert_eq!((default.width, default.height), (1382, 853));
        assert_eq!(default.x, (1920 - (1382 + 16)) / 2);
        assert_eq!(default.y, (1040 - (853 + 39)) / 2);

        let only_high_dpi = [monitor_dpi(0, 0, 3840, 2160, 192, true)];
        let default = default_window_state(&only_high_dpi);
        assert_eq!((default.width, default.height), (2765, 1771));
        assert_eq!(default.x, (3840 - (2765 + 32)) / 2);
        assert_eq!(default.y, (2160 - (1771 + 78)) / 2);
    }

    #[test]
    fn client_size_is_preserved_across_dpi_via_frame_insets_roundtrip() {
        // Saved geometry is physical pixels: x/y are the outer top-left and
        // width/height are the client size. Crossing DPI changes only the
        // frame insets, so the outer rect grows while the client size stays
        // intact; the client origin can shift by the inset delta because x/y
        // remain the outer top-left.
        let persisted = WindowState {
            x: 2200,
            y: 100,
            width: 2240,
            height: 1480,
            maximized: false,
        };
        let insets_96 = FrameInsets {
            left: 8,
            top: 31,
            right: 8,
            bottom: 8,
        };
        let insets_144 = FrameInsets {
            left: 12,
            top: 46,
            right: 12,
            bottom: 12,
        };
        let insets_200 = FrameInsets {
            left: 16,
            top: 62,
            right: 16,
            bottom: 16,
        };

        // 96 -> 144 -> 96 round trip through the same size math used by
        // `apply_window_geometry`: client size is constant, outer size follows
        // the insets at each DPI.
        let outer_96 = outer_size_for_client(persisted.width, persisted.height, insets_96);
        let outer_144 = outer_size_for_client(persisted.width, persisted.height, insets_144);
        assert_eq!(outer_96, (2240 + 16, 1480 + 39));
        assert_eq!(outer_144, (2240 + 24, 1480 + 58));
        // Removing the 144-DPI insets recovers the exact physical client size.
        assert_eq!(
            (
                outer_144.0 - insets_144.left - insets_144.right,
                outer_144.1 - insets_144.top - insets_144.bottom,
            ),
            (persisted.width, persisted.height)
        );
        // Returning to 96 DPI produces the original outer size again.
        let outer_96_again = outer_size_for_client(persisted.width, persisted.height, insets_96);
        assert_eq!(outer_96_again, outer_96);
        assert_ne!(
            (persisted.width, persisted.height),
            (
                (persisted.width as f64 * 144.0 / 96.0).round() as i32,
                (persisted.height as f64 * 144.0 / 96.0).round() as i32,
            ),
            "a generic logical-size-preserving WM_DPICHANGED rescale would scale the client"
        );

        assert_eq!(
            outer_size_for_client(persisted.width, persisted.height, insets_200),
            (2240 + 32, 1480 + 78)
        );
        assert_eq!(outer_size_for_client(0, 0, FrameInsets::default()), (1, 1));
    }

    #[test]
    fn logical_window_rect_converts_to_physical_with_window_scale() {
        let physical = physical_window_state(120.0, 80.0, 1120.0, 740.0, 1.5, true).unwrap();
        assert_eq!(
            physical,
            WindowState {
                x: 180,
                y: 120,
                width: 1680,
                height: 1110,
                maximized: true,
            }
        );
        assert_eq!(
            physical_window_state(0.0, 0.0, 1120.0, 740.0, 0.0, false),
            None
        );
        assert_eq!(
            physical_window_state(f32::NAN, 0.0, 1120.0, 740.0, 1.0, false),
            None
        );
    }

    #[test]
    fn no_overlap_centers_on_primary_and_preserves_min_on_small_monitor() {
        let monitors = [
            monitor(1920, 0, 1600, 900, false),
            monitor(0, 0, 800, 600, true),
        ];
        let centered = clamp_window_state(state(-4000, -4000, 1000, 700), &monitors);
        // The legacy minimum window is larger than this small work area; anchor
        // its top-left at the monitor origin so the title bar stays reachable.
        assert_eq!((centered.x, centered.y), (0, 0));
        // Legacy minimum size is enforced even when the work area is smaller.
        assert_eq!((centered.width, centered.height), (MIN_WIDTH, MIN_HEIGHT));

        // Work area smaller than the legacy minimum: shrink to fit with an
        // 8px margin around the frame instead of overflowing.
        let default = default_window_state(&monitors);
        assert_eq!((default.width, default.height), (768, 545));
        assert_eq!((default.x, default.y), (8, 8));
    }

    #[test]
    fn close_policy_hides_once_and_respects_quit() {
        let first = close_window_decision(false, true, false).unwrap();
        assert!(first.hide);
        assert!(first.show_hint);
        let later = close_window_decision(false, true, true).unwrap();
        assert!(later.hide);
        assert!(!later.show_hint);
        assert_eq!(close_window_decision(true, true, false), None);
        assert_eq!(close_window_decision(false, false, false), None);
    }
}
