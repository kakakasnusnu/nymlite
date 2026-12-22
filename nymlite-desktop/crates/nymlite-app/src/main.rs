#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)] // placeholder screens and future-phase widget helpers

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
    shell::run()
}
