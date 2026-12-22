#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)] // placeholder screens and future-phase widget helpers

//! NymLite native shell — Phase 2.
//!
//! Module layout:
//! - `app`: application state, actions, screen router, top bar and diagnostics
//! - `bridge`: background Tokio thread owning the daemon `RpcClient`, plus the
//!   UI → daemon command channel
//! - `screens`: Connect (full) and Locations/Settings/Onboarding placeholders
//! - `widgets`: reusable controls ported from the legacy `styles.css`
//! - `theme`, `icons`, `flags`, `nodes`, `map`, `status`: visual/parity assets
//!   and ported pure logic.
//!
//! Diagnostics from Phase 0/1 remain available:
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
mod status;
mod theme;
mod widgets;

use app::NymLiteApp;
use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title("NymLite"),
        ..Default::default()
    };

    eframe::run_native(
        "NymLite",
        options,
        Box::new(|cc| Ok(Box::new(NymLiteApp::new(cc)))),
    )
}
