//! Window geometry persistence and monitor clamping.
//!
//! Pure validation/clamping helpers live in this module so they can be unit
//! tested without a display. The file format is deliberately tiny and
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

/// Legacy NymLite defaults (`nym-vpn-app/src-tauri/src/window.rs`).
pub const DEFAULT_WIDTH: i32 = 1120;
pub const DEFAULT_HEIGHT: i32 = 740;
pub const MIN_WIDTH: i32 = 940;
pub const MIN_HEIGHT: i32 = 620;
pub const MAX_WIDTH: i32 = 1680;
pub const MAX_HEIGHT: i32 = 1150;

/// Anything farther out than a million logical pixels is corrupt data.
const MAX_ABS_COORD: i32 = 1_000_000;
const MAX_DIMENSION: i32 = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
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

/// One monitor's usable work area in the same (logical) coordinate space as
/// the persisted window rect. `x`/`y` are the top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

impl MonitorArea {
    fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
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

/// Basic integrity check for values read from disk. Plausible-but-offscreen
/// rects are accepted and moved on-screen by [`clamp_window_state`]; negative
/// dimensions and absurd coordinates are rejected as corrupt.
pub fn validate_window_state(state: WindowState) -> bool {
    state.width > 0
        && state.height > 0
        && state.width <= MAX_DIMENSION
        && state.height <= MAX_DIMENSION
        && state.x.abs() <= MAX_ABS_COORD
        && state.y.abs() <= MAX_ABS_COORD
}

/// Clamps a rect to the minimum/maximum legacy sizes and onto a visible
/// monitor work area. If `monitors` is empty the size is still clamped and
/// the position left untouched (there is nothing to clamp against).
pub fn clamp_window_state(state: WindowState, monitors: &[MonitorArea]) -> WindowState {
    let mut width = state.width.clamp(MIN_WIDTH, MAX_WIDTH);
    let mut height = state.height.clamp(MIN_HEIGHT, MAX_HEIGHT);
    let mut maximized = state.maximized;

    if monitors.is_empty() {
        return WindowState {
            x: state.x.clamp(-MAX_ABS_COORD, MAX_ABS_COORD),
            y: state.y.clamp(-MAX_ABS_COORD, MAX_ABS_COORD),
            width,
            height,
            maximized,
        };
    }

    let best = monitors.iter().copied().max_by_key(|monitor| {
        monitor.intersection_area(WindowState {
            width,
            height,
            ..state
        })
    });
    let primary = monitors
        .iter()
        .copied()
        .find(|monitor| monitor.primary)
        .unwrap_or(monitors[0]);
    let had_overlap = best.is_some_and(|monitor| {
        monitor.intersection_area(WindowState {
            width,
            height,
            ..state
        }) > 0
    });
    let monitor = if had_overlap { best.unwrap() } else { primary };

    // Keep the legacy minimum size even on small remote/virtual displays,
    // but never grow past the monitor when the user asked for a larger size.
    width = width.min(monitor.width.max(MIN_WIDTH));
    height = height.min(monitor.height.max(MIN_HEIGHT));
    width = width.max(MIN_WIDTH);
    height = height.max(MIN_HEIGHT);
    width = width.min(MAX_WIDTH);
    height = height.min(MAX_HEIGHT);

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

    // Preserve `maximized` only when the restored state is sane.
    if !validate_window_state(WindowState {
        x,
        y,
        width,
        height,
        maximized,
    }) {
        maximized = false;
    }

    WindowState {
        x,
        y,
        width,
        height,
        maximized,
    }
}

/// Centers the default window on the primary monitor.
pub fn default_window_state(monitors: &[MonitorArea]) -> WindowState {
    let mut state = WindowState::default_centered();
    if let Some(monitor) = monitors
        .iter()
        .copied()
        .find(|m| m.primary)
        .or_else(|| monitors.first().copied())
    {
        state.x = monitor.x + (monitor.width - state.width).max(0) / 2;
        state.y = monitor.y + (monitor.height - state.height).max(0) / 2;
    }
    state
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

/// Enumerates monitor work areas in logical points using each monitor's DPI
/// scale. Monitor work areas exclude the taskbar, matching Windows' own
/// placement constraints. Falls back to an empty list if enumeration fails.
pub fn enumerate_monitors_logical() -> Vec<MonitorArea> {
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
            let scale =
                if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
                    == 0
                    && dpi_x > 0
                {
                    dpi_x as f32 / 96.0
                } else {
                    system_dpi_scale()
                };
            monitors.push(MonitorArea {
                x: (info.rcWork.left as f32 / scale).round() as i32,
                y: (info.rcWork.top as f32 / scale).round() as i32,
                width: ((info.rcWork.right.saturating_sub(info.rcWork.left)) as f32 / scale).round()
                    as i32,
                height: ((info.rcWork.bottom.saturating_sub(info.rcWork.top)) as f32 / scale)
                    .round() as i32,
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

pub fn system_dpi_scale() -> f32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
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

        let default = default_window_state(&monitors);
        assert_eq!(default.width, DEFAULT_WIDTH);
        assert_eq!(default.height, DEFAULT_HEIGHT);
        assert_eq!(default.x, 0); // 800 wide primary, window wider -> anchored left
        assert_eq!(default.y, 0);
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
