#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]
// placeholder screens and future-phase widget helpers
// Clippy gates (`-D warnings` in CI) with crate-level allowances for
// patterns that are intentional here:
// - FFI structs are built via `Default` + field assignment (`cbSize` etc.)
// - egui paint helpers legitimately take many parameters
// - `to_*` accessors on `Copy` types and `Set*` command variants are APIs
// - a few long-lived channel/state alias types predate `type` factoring
#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::wrong_self_convention)]
#![allow(clippy::enum_variant_names)]
#![allow(clippy::type_complexity)]

//! NymLite native shell.
//!
//! Module layout:
//! - `app`: application state, actions, screen router, top bar and diagnostics
//! - `bridge`: background Tokio thread owning the daemon `RpcClient`, plus the
//!   UI → daemon command channel
//! - `screens`: Connect, Locations, Settings and Onboarding
//! - `shell`: Phase 5 Windows integration (single instance, tray, window
//!   persistence, autostart, notifications, external links, logging, startup
//!   error screen)
//! - `widgets`: reusable controls ported from the legacy `styles.css`
//! - `theme`, `icons`, `flags`, `nodes`, `map`, `status`: visual/parity assets
//!   and ported pure logic.
//!
//! Diagnostics remain available:
//! `--bench [seconds]` pans the zoomed map every frame, `--idle [seconds]`
//! counts repaints while nothing happens, and `--trace` (or a non-zero
//! `NYMLITE_TRACE`) logs bridge/command activity.

mod app;
mod assets;
mod bridge;
mod flags;
mod icons;
mod map;
mod nodes;
mod screens;
mod shell;
mod status;
mod theme;
mod widgets;

fn main() -> eframe::Result {
    // Headless daemon registration used by the installer (already
    // elevated, so no second UAC): verify bundled payload, install the
    // nym-vpnd service only, exit 0/1.
    let args: Vec<String> = std::env::args().collect();
    if shell::daemon_install::wants_install_daemon(&args) {
        let _ = shell::logger::init();
        let ok = shell::daemon_install::install_bundled_blocking();
        std::process::exit(if ok { 0 } else { 1 });
    }
    shell::run()
}
