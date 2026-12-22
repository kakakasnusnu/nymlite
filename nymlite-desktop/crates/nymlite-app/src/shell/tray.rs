//! Windows tray icon, state-aware context menu, tooltips and balloons.
//!
//! A hidden top-level message window (`NymLiteShellWindow`) owns the tray
//! icon and receives its mouse callbacks. The window proc never touches app
//! state directly: it queues [`TrayAction`]s and wakes egui with
//! `Context::request_repaint()`. The shell's per-frame hook drains the queue
//! and dispatches actions through the existing app action methods.
//!
//! Icons are the legacy tray PNGs embedded at build time; the executable's
//! multi-size `.ico` is embedded separately by `build.rs`.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use nym_vpn_lib_types::TunnelState;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, HICON, HMENU, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    UnregisterClassW, WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::bridge::DaemonState;
use crate::nodes::{self, PowerAction, TunnelKind, VpnMode};
use crate::shell::notifications::{Balloon, BalloonKind};
use crate::shell::single_instance::{APP_TITLE, SHELL_WINDOW_CLASS, WM_APP_REOPEN};
use crate::status::StatusInfo;

/// Callback message for the tray icon (WM_APP range).
pub const WM_APP_TRAY: u32 = WM_APP + 10;

const TRAY_ICON_ID: u32 = 1;

// Menu command ids. Info rows use ids above the action range and are
// appended disabled; they intentionally map to no action.
pub const MENU_SHOW_HIDE: u32 = 1;
pub const MENU_NAV_CONNECT: u32 = 3;
pub const MENU_NAV_LOCATIONS: u32 = 4;
pub const MENU_NAV_SETTINGS: u32 = 5;
pub const MENU_QUIT: u32 = 6;
pub const MENU_CONNECT: u32 = 10;
pub const MENU_DISCONNECT: u32 = 11;
const MENU_STATUS_INFO: u32 = 100;
const MENU_MODE_INFO: u32 = 101;

const ICON_DEFAULT_PNG: &[u8] = include_bytes!("../assets/shell/tray_icon.png");
const ICON_CONNECTED_PNG: &[u8] = include_bytes!("../assets/shell/tray_icon_connected.png");
const ICON_CONNECTING_PNG: &[u8] = include_bytes!("../assets/shell/tray_icon_connecting.png");
const ICON_DISCONNECTED_PNG: &[u8] = include_bytes!("../assets/shell/tray_icon_disconnected.png");
const ICON_ERROR_PNG: &[u8] = include_bytes!("../assets/shell/tray_icon_error.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconKind {
    Default,
    Connected,
    Connecting,
    Disconnected,
    Error,
}

impl TrayIconKind {
    fn png(self) -> &'static [u8] {
        match self {
            Self::Default => ICON_DEFAULT_PNG,
            Self::Connected => ICON_CONNECTED_PNG,
            Self::Connecting => ICON_CONNECTING_PNG,
            Self::Disconnected => ICON_DISCONNECTED_PNG,
            Self::Error => ICON_ERROR_PNG,
        }
    }
}

/// Legacy `IconKind::from(&TunnelState)` mapping.
pub fn icon_kind_for_tunnel_kind(kind: TunnelKind) -> TrayIconKind {
    match kind {
        TunnelKind::Connected => TrayIconKind::Connected,
        TunnelKind::Connecting | TunnelKind::Disconnecting => TrayIconKind::Connecting,
        TunnelKind::Disconnected => TrayIconKind::Disconnected,
        TunnelKind::Error | TunnelKind::Offline => TrayIconKind::Error,
    }
}

/// State-aware tray icon, including daemon-down states before any tunnel
/// state has arrived.
pub fn tray_icon_kind(tunnel: Option<&TunnelState>, daemon: Option<&DaemonState>) -> TrayIconKind {
    match tunnel {
        Some(state) => icon_kind_for_tunnel_kind(nodes::tunnel_kind(Some(state))),
        None => match daemon {
            Some(
                DaemonState::Down(_) | DaemonState::AuthDenied | DaemonState::NonCompat { .. },
            ) => TrayIconKind::Error,
            _ => TrayIconKind::Default,
        },
    }
}

/// Menu actions queued by the tray window proc or dispatched from the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    ShowWindow,
    Connect,
    Disconnect,
    ShowConnect,
    ShowLocations,
    ShowSettings,
    Quit,
}

/// Translates a Win32 menu command id to an app action. Info rows and
/// unknown ids map to `None`.
pub fn action_for_menu_id(id: u32) -> Option<TrayAction> {
    match id {
        MENU_SHOW_HIDE => Some(TrayAction::ToggleWindow),
        MENU_CONNECT => Some(TrayAction::Connect),
        MENU_DISCONNECT => Some(TrayAction::Disconnect),
        MENU_NAV_CONNECT => Some(TrayAction::ShowConnect),
        MENU_NAV_LOCATIONS => Some(TrayAction::ShowLocations),
        MENU_NAV_SETTINGS => Some(TrayAction::ShowSettings),
        MENU_QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

/// State-aware tray menu labels. Rebuilt every frame into a global snapshot;
/// right-click builds a fresh native popup from that snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuModel {
    pub show_hide_label: String,
    pub primary_action: TrayAction,
    pub primary_label: String,
    pub primary_enabled: bool,
    pub status_line: String,
    pub mode_line: String,
    pub quit_label: String,
}

impl Default for TrayMenuModel {
    fn default() -> Self {
        Self {
            show_hide_label: "Show/Hide".to_owned(),
            primary_action: TrayAction::Connect,
            primary_label: "Connect".to_owned(),
            primary_enabled: false,
            status_line: "Status: Starting...".to_owned(),
            mode_line: "Mode: WireGuard".to_owned(),
            quit_label: "Quit (disconnect)".to_owned(),
        }
    }
}

pub fn vpn_mode_label(mode: VpnMode) -> &'static str {
    match mode {
        VpnMode::Wg => "WireGuard",
        VpnMode::Mixnet => "Mixnet",
    }
}

/// Builds the tray menu model from the same tunnel/status state the UI uses.
pub fn menu_model(
    kind: TunnelKind,
    busy: bool,
    mode: VpnMode,
    status: &StatusInfo,
) -> TrayMenuModel {
    let power = nodes::power_action(kind, busy);
    let (primary_action, primary_enabled) = match power {
        PowerAction::Connect => (TrayAction::Connect, true),
        PowerAction::Disconnect => (TrayAction::Disconnect, true),
        PowerAction::None => match kind {
            TunnelKind::Connected | TunnelKind::Connecting | TunnelKind::Disconnecting => {
                (TrayAction::Disconnect, false)
            }
            _ => (TrayAction::Connect, false),
        },
    };
    let primary_label = match primary_action {
        TrayAction::Disconnect => "Disconnect",
        _ => "Connect",
    };
    TrayMenuModel {
        show_hide_label: "Show/Hide".to_owned(),
        primary_action,
        primary_label: primary_label.to_owned(),
        primary_enabled,
        status_line: format!("Status: {}", status.label),
        mode_line: format!("Mode: {}", vpn_mode_label(mode)),
        quit_label: "Quit (disconnect)".to_owned(),
    }
}

/// State-aware tooltip, capped to the 127 UTF-16 unit `szTip` field.
pub fn tray_tooltip(status: &StatusInfo) -> String {
    truncate_chars(
        &format!("{} - {}: {}", APP_TITLE, status.label, status.detail),
        118,
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('~');
        out
    }
}

// ---------------------------------------------------------------------------
// Shared wake/event plumbing used by the window proc and shell hook.

static ACTION_QUEUE: Mutex<VecDeque<TrayAction>> = Mutex::new(VecDeque::new());
static MENU_SNAPSHOT: Mutex<Option<TrayMenuModel>> = Mutex::new(None);
static WAKE_CONTEXT: Mutex<Option<eframe::egui::Context>> = Mutex::new(None);
static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);
static TASKBAR_RECREATED: AtomicBool = AtomicBool::new(false);

/// Stores the current menu model for the next right-click popup.
pub fn set_menu_model(model: TrayMenuModel) {
    if let Ok(mut slot) = MENU_SNAPSHOT.lock() {
        *slot = Some(model);
    }
}

/// Drains queued events; called on the UI thread each frame.
pub fn drain_actions() -> Vec<TrayAction> {
    match ACTION_QUEUE.lock() {
        Ok(mut queue) => queue.drain(..).collect(),
        Err(poisoned) => {
            let mut queue = poisoned.into_inner();
            queue.drain(..).collect()
        }
    }
}

fn push_action(action: TrayAction) {
    match ACTION_QUEUE.lock() {
        Ok(mut queue) => queue.push_back(action),
        Err(poisoned) => poisoned.into_inner().push_back(action),
    }
    wake_ui();
}

fn wake_ui() {
    let context = match WAKE_CONTEXT.lock() {
        Ok(slot) => slot.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    if let Some(context) = context {
        context.request_repaint();
    }
}

fn store_wake_context(ctx: &eframe::egui::Context) {
    match WAKE_CONTEXT.lock() {
        Ok(mut slot) => *slot = Some(ctx.clone()),
        Err(poisoned) => *poisoned.into_inner() = Some(ctx.clone()),
    }
}

/// True once after Explorer (re)creates the taskbar; the shell then re-adds
/// the tray icon.
pub fn take_taskbar_recreated() -> bool {
    TASKBAR_RECREATED.swap(false, Ordering::SeqCst)
}

fn menu_model_snapshot() -> TrayMenuModel {
    match MENU_SNAPSHOT.lock() {
        Ok(slot) => slot.clone().unwrap_or_default(),
        Err(poisoned) => poisoned.into_inner().clone().unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// Window proc + popup menu.

unsafe extern "system" fn shell_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = TASKBAR_CREATED_MESSAGE.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg {
        TASKBAR_RECREATED.store(true, Ordering::SeqCst);
        wake_ui();
        return 0;
    }
    if msg == WM_APP_TRAY {
        let event = lparam as u32;
        match event {
            WM_LBUTTONUP => push_action(TrayAction::ToggleWindow),
            WM_LBUTTONDBLCLK => push_action(TrayAction::ShowWindow),
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_tray_menu(hwnd) },
            _ => {}
        }
        return 0;
    }
    if msg == WM_APP_REOPEN {
        push_action(TrayAction::ShowWindow);
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn append_item(menu: HMENU, id: u32, label: &str, enabled: bool) {
    let text = wide_null(label);
    let flags = MF_STRING | if enabled { 0 } else { MF_GRAYED };
    unsafe {
        AppendMenuW(menu, flags, id as usize, text.as_ptr());
    }
}

unsafe fn append_separator(menu: HMENU) {
    unsafe {
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let model = menu_model_snapshot();
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    unsafe {
        append_item(menu, MENU_SHOW_HIDE, &model.show_hide_label, true);
        append_separator(menu);
        let primary_id = if model.primary_action == TrayAction::Disconnect {
            MENU_DISCONNECT
        } else {
            MENU_CONNECT
        };
        append_item(
            menu,
            primary_id,
            &model.primary_label,
            model.primary_enabled,
        );
        append_separator(menu);
        append_item(menu, MENU_NAV_CONNECT, "Open Connect", true);
        append_item(menu, MENU_NAV_LOCATIONS, "Open Locations", true);
        append_item(menu, MENU_NAV_SETTINGS, "Open Settings", true);
        append_separator(menu);
        append_item(menu, MENU_STATUS_INFO, &model.status_line, false);
        append_item(menu, MENU_MODE_INFO, &model.mode_line, false);
        append_separator(menu);
        append_item(menu, MENU_QUIT, &model.quit_label, true);
    }

    let mut cursor = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let positioned = unsafe { GetCursorPos(&mut cursor) } != 0;
    let (x, y) = if positioned {
        (cursor.x, cursor.y)
    } else {
        (0, 0)
    };
    unsafe {
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            x,
            y,
            hwnd,
            std::ptr::null(),
        );
        // Standard tray-menu handoff so a click elsewhere dismisses it.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        if cmd > 0
            && let Some(action) = action_for_menu_id(cmd as u32)
        {
            push_action(action);
        }
    }
}

// ---------------------------------------------------------------------------
// Tray icons.

fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("tray icon PNG header: {err}"))?;
    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|err| format!("tray icon PNG decode: {err}"))?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err("tray icon PNG must be 8-bit RGBA".to_owned());
    }
    buffer.truncate(info.buffer_size());
    Ok((info.width, info.height, buffer))
}

fn rgba_to_hicon(width: u32, height: u32, rgba: Vec<u8>) -> Result<HICON, String> {
    let pixel_count = (width as usize).saturating_mul(height as usize);
    if rgba.len() != pixel_count * 4 || pixel_count == 0 {
        return Err("tray icon pixel data has an unexpected size".to_owned());
    }
    let mut and_mask = Vec::with_capacity(pixel_count);
    let mut bgra = rgba;
    for pixel in bgra.chunks_exact_mut(4) {
        and_mask.push(pixel[3].wrapping_sub(u8::MAX));
        pixel.swap(0, 2);
    }
    let icon = unsafe {
        CreateIcon(
            std::ptr::null_mut(),
            width as i32,
            height as i32,
            1,
            32,
            and_mask.as_ptr(),
            bgra.as_ptr(),
        )
    };
    if icon.is_null() {
        Err("CreateIcon failed for tray icon".to_owned())
    } else {
        Ok(icon)
    }
}

fn load_hicon(bytes: &[u8]) -> Result<isize, String> {
    let (width, height, rgba) = decode_png_rgba(bytes)?;
    rgba_to_hicon(width, height, rgba).map(|icon| icon as isize)
}

struct TrayIcons {
    default: isize,
    connected: isize,
    connecting: isize,
    disconnected: isize,
    error: isize,
}

impl TrayIcons {
    fn load() -> Result<Self, String> {
        Ok(Self {
            default: load_hicon(ICON_DEFAULT_PNG)?,
            connected: load_hicon(ICON_CONNECTED_PNG)?,
            connecting: load_hicon(ICON_CONNECTING_PNG)?,
            disconnected: load_hicon(ICON_DISCONNECTED_PNG)?,
            error: load_hicon(ICON_ERROR_PNG)?,
        })
    }

    fn get(&self, kind: TrayIconKind) -> HICON {
        let raw = match kind {
            TrayIconKind::Default => self.default,
            TrayIconKind::Connected => self.connected,
            TrayIconKind::Connecting => self.connecting,
            TrayIconKind::Disconnected => self.disconnected,
            TrayIconKind::Error => self.error,
        };
        raw as HICON
    }
}

impl Drop for TrayIcons {
    fn drop(&mut self) {
        for raw in [
            self.default,
            self.connected,
            self.connecting,
            self.disconnected,
            self.error,
        ] {
            if raw != 0 {
                unsafe {
                    DestroyIcon(raw as HICON);
                }
            }
        }
    }
}

fn fill_wide(buffer: &mut [u16], text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let copy_len = units.len().min(buffer.len().saturating_sub(1));
    buffer[..copy_len].copy_from_slice(&units[..copy_len]);
    for slot in &mut buffer[copy_len..] {
        *slot = 0;
    }
}

pub struct TrayHandle {
    hwnd: isize,
    icons: TrayIcons,
    current_icon: TrayIconKind,
    current_tooltip: String,
}

impl TrayHandle {
    /// Registers the hidden shell window, loads the five legacy tray icons
    /// and adds the icon to the notification area.
    pub fn create(ctx: &eframe::egui::Context) -> Result<Self, String> {
        store_wake_context(ctx);
        let icons = TrayIcons::load()?;

        let class_w = wide_null(SHELL_WINDOW_CLASS);
        let title_w = wide_null(APP_TITLE);
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let mut wndclass: WNDCLASSEXW = unsafe { std::mem::zeroed() };
        wndclass.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wndclass.lpfnWndProc = Some(shell_wndproc);
        wndclass.hInstance = hinstance;
        wndclass.lpszClassName = class_w.as_ptr();
        let atom = unsafe { RegisterClassExW(&wndclass) };
        if atom == 0 {
            let err = std::io::Error::last_os_error();
            // ERROR_CLASS_ALREADY_EXISTS is fine (for example after a retry).
            if err.raw_os_error() != Some(1410) {
                return Err(format!("register shell window class failed: {err}"));
            }
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_w.as_ptr(),
                title_w.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let err = std::io::Error::last_os_error();
            unsafe { UnregisterClassW(class_w.as_ptr(), hinstance) };
            return Err(format!("create shell message window failed: {err}"));
        }

        let taskbar_msg = unsafe { RegisterWindowMessageW(wide_null("TaskbarCreated").as_ptr()) };
        TASKBAR_CREATED_MESSAGE.store(taskbar_msg, Ordering::Relaxed);
        TASKBAR_RECREATED.store(false, Ordering::SeqCst);

        let handle = Self {
            hwnd: hwnd as isize,
            icons,
            current_icon: TrayIconKind::Default,
            current_tooltip: APP_TITLE.to_owned(),
        };
        let tooltip = APP_TITLE.to_owned();
        let mut nid = handle.nid_base();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = handle.icons.get(TrayIconKind::Default);
        fill_wide(&mut nid.szTip, &tooltip);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if added == 0 {
            unsafe {
                DestroyWindow(hwnd);
                UnregisterClassW(class_w.as_ptr(), hinstance);
            }
            return Err("could not add the NymLite system tray icon".to_owned());
        }
        Ok(handle)
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn nid_base(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd as HWND;
        nid.uID = TRAY_ICON_ID;
        nid
    }

    /// Updates icon and/or tooltip when they changed. Returns false if the
    /// shell rejected the modification.
    pub fn update(&mut self, kind: TrayIconKind, tooltip: &str) -> bool {
        let icon_changed = kind != self.current_icon;
        let tip_changed = tooltip != self.current_tooltip;
        if !icon_changed && !tip_changed {
            return true;
        }
        let mut nid = self.nid_base();
        nid.uFlags = 0;
        if icon_changed {
            nid.uFlags |= NIF_ICON;
            nid.hIcon = self.icons.get(kind);
        }
        if tip_changed {
            nid.uFlags |= NIF_TIP;
            fill_wide(&mut nid.szTip, tooltip);
        }
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) } != 0;
        if ok {
            self.current_icon = kind;
            self.current_tooltip = tooltip.to_owned();
        }
        ok
    }

    /// Re-adds the icon after Explorer restarted (`TaskbarCreated`).
    pub fn readd(&mut self) -> bool {
        let mut nid = self.nid_base();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.icons.get(self.current_icon);
        fill_wide(&mut nid.szTip, &self.current_tooltip);
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 }
    }

    /// Shows a toast/balloon through the notification-area icon.
    pub fn notify(&self, balloon: &Balloon) -> bool {
        let mut nid = self.nid_base();
        nid.uFlags = NIF_INFO;
        fill_wide(&mut nid.szInfoTitle, &balloon.title);
        fill_wide(&mut nid.szInfo, &balloon.body);
        nid.dwInfoFlags = match balloon.kind {
            BalloonKind::Info => NIIF_INFO,
            BalloonKind::Warning => NIIF_WARNING,
            BalloonKind::Error => NIIF_ERROR,
        };
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        let mut nid = self.nid_base();
        nid.uFlags = 0;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
            DestroyWindow(self.hwnd as HWND);
        }
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class_w = wide_null(SHELL_WINDOW_CLASS);
        unsafe { UnregisterClassW(class_w.as_ptr(), hinstance) };
        // `icons` drops next and destroys each HICON.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{StatusInfo, Tone, status_info};

    fn status(label: &'static str, detail: &str) -> StatusInfo {
        StatusInfo {
            tone: Tone::Ok,
            pulse: false,
            label,
            detail: detail.to_owned(),
        }
    }

    #[test]
    fn menu_ids_map_to_tray_actions() {
        assert_eq!(
            action_for_menu_id(MENU_SHOW_HIDE),
            Some(TrayAction::ToggleWindow)
        );
        assert_eq!(action_for_menu_id(MENU_CONNECT), Some(TrayAction::Connect));
        assert_eq!(
            action_for_menu_id(MENU_DISCONNECT),
            Some(TrayAction::Disconnect)
        );
        assert_eq!(
            action_for_menu_id(MENU_NAV_CONNECT),
            Some(TrayAction::ShowConnect)
        );
        assert_eq!(
            action_for_menu_id(MENU_NAV_LOCATIONS),
            Some(TrayAction::ShowLocations)
        );
        assert_eq!(
            action_for_menu_id(MENU_NAV_SETTINGS),
            Some(TrayAction::ShowSettings)
        );
        assert_eq!(action_for_menu_id(MENU_QUIT), Some(TrayAction::Quit));
        assert_eq!(action_for_menu_id(MENU_STATUS_INFO), None);
        assert_eq!(action_for_menu_id(MENU_MODE_INFO), None);
        assert_eq!(action_for_menu_id(0), None);
        assert_eq!(action_for_menu_id(9999), None);
    }

    #[test]
    fn menu_model_is_state_aware() {
        let info = status("Connected", "Tunnel active");
        let connected = menu_model(TunnelKind::Connected, false, VpnMode::Wg, &info);
        assert_eq!(connected.primary_action, TrayAction::Disconnect);
        assert_eq!(connected.primary_label, "Disconnect");
        assert!(connected.primary_enabled);
        assert_eq!(connected.status_line, "Status: Connected");
        assert_eq!(connected.mode_line, "Mode: WireGuard");
        assert_eq!(connected.quit_label, "Quit (disconnect)");

        let disconnected = menu_model(
            TunnelKind::Disconnected,
            false,
            VpnMode::Mixnet,
            &status("Service connected", "daemon v1"),
        );
        assert_eq!(disconnected.primary_action, TrayAction::Connect);
        assert_eq!(disconnected.primary_label, "Connect");
        assert!(disconnected.primary_enabled);
        assert_eq!(disconnected.mode_line, "Mode: Mixnet");

        let error = menu_model(
            TunnelKind::Error,
            false,
            VpnMode::Wg,
            &status("Connection failed", "Could not configure DNS."),
        );
        assert_eq!(error.primary_action, TrayAction::Connect);
        assert!(error.primary_enabled);

        // In-flight connect/disconnect disables the primary item.
        let busy = menu_model(TunnelKind::Disconnected, true, VpnMode::Wg, &info);
        assert!(!busy.primary_enabled);
        let disconnecting = menu_model(TunnelKind::Disconnecting, false, VpnMode::Wg, &info);
        assert_eq!(disconnecting.primary_action, TrayAction::Disconnect);
        assert!(!disconnecting.primary_enabled);
        let connecting = menu_model(TunnelKind::Connecting, false, VpnMode::Wg, &info);
        // While connecting, the primary item offers Disconnect (matches the
        // Connect screen power button, which cancels the attempt).
        assert_eq!(connecting.primary_action, TrayAction::Disconnect);
        assert!(connecting.primary_enabled);
    }

    #[test]
    fn tray_icon_matches_legacy_tunnel_states() {
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Connected),
            TrayIconKind::Connected
        );
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Connecting),
            TrayIconKind::Connecting
        );
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Disconnecting),
            TrayIconKind::Connecting
        );
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Disconnected),
            TrayIconKind::Disconnected
        );
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Error),
            TrayIconKind::Error
        );
        assert_eq!(
            icon_kind_for_tunnel_kind(TunnelKind::Offline),
            TrayIconKind::Error
        );

        assert_eq!(tray_icon_kind(None, None), TrayIconKind::Default);
        assert_eq!(
            tray_icon_kind(Some(&TunnelState::Disconnected), None),
            TrayIconKind::Disconnected
        );
        assert_eq!(
            tray_icon_kind(None, Some(&DaemonState::Down("offline".into()))),
            TrayIconKind::Error
        );
        assert_eq!(
            tray_icon_kind(None, Some(&DaemonState::AuthDenied)),
            TrayIconKind::Error
        );
    }

    #[test]
    fn tooltip_is_state_aware_and_bounded() {
        let short = tray_tooltip(&status("Connected", "Tunnel active"));
        assert_eq!(short, "NymLite - Connected: Tunnel active");
        let long = tray_tooltip(&status(
            "Connection failed",
            &"some very long detail ".repeat(30),
        ));
        assert!(long.chars().count() <= 118);
        assert!(long.starts_with("NymLite - Connection failed:"));
        assert_eq!(status_info(None, None, None).label, "Starting…");
    }

    #[test]
    fn embedded_tray_icons_are_valid_rgba_pngs() {
        for kind in [
            TrayIconKind::Default,
            TrayIconKind::Connected,
            TrayIconKind::Connecting,
            TrayIconKind::Disconnected,
            TrayIconKind::Error,
        ] {
            let (width, height, rgba) = decode_png_rgba(kind.png()).unwrap();
            assert!(width >= 16 && height >= 16);
            assert_eq!(rgba.len(), (width * height * 4) as usize);
        }
    }
}
