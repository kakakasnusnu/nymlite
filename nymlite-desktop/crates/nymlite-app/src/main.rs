#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)] // spike: palette and geometry helpers land in later screens

//! NymLite native shell — Phase 1.
//!
//! Phase 0 proved the rendering baseline: an egui/eframe window draws the
//! 174-country Natural Earth map with pan/zoom/hover at 60+ fps and zero idle
//! repaints. Phase 1 adds the live daemon bridge (`bridge`): a background
//! Tokio thread talks to `nym-vpnd` over the named-pipe gRPC interface and
//! the top bar shows the daemon/tunnel status (`status`), ported from the
//! legacy Tauri client.
//!
//! `--bench [seconds]` pans the zoomed map every frame, prints per-second
//! frame statistics to stdout and exits; used to verify the Phase 0 gate.
//! `--idle [seconds]` counts repaints while nothing happens, so zero-idle
//! repaint can be verified without screenshots.
//! `--trace` (or a non-zero `NYMLITE_TRACE`) logs bridge activity and status
//! transitions to stdout.

mod assets;
mod bridge;
mod map;
mod status;
mod theme;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bridge::{Bridge, BridgeEvent, DaemonState};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Key, PointerButton, Pos2, Rect, Sense, Shape,
    Stroke, pos2, vec2,
};
use map::{MapFit, MapView, World, map_height, view_for_bbox};
use nym_vpn_lib_types::{AccountControllerState, TunnelState, VpnServiceConfig};
use status::{StatusInfo, Tone};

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

#[derive(Clone, Copy)]
struct Anim {
    from: MapView,
    to: MapView,
    start: f64,
    duration: f64,
}

struct Bench {
    duration: f64,
    start: f64,
    last_report: f64,
    pan_dir: f32,
    frames: Vec<f32>,
}

impl Bench {
    fn report(label: &str, frames: &[f32]) {
        if frames.is_empty() {
            return;
        }
        let mut sorted = frames.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let sum: f32 = frames.iter().sum();
        let avg = sum / frames.len() as f32;
        let p95 = sorted[((frames.len() - 1) as f32 * 0.95) as usize];
        let max = *sorted.last().unwrap();
        println!(
            "[bench] {label}: frames={} avg={avg:.2}ms p95={p95:.2}ms max={max:.2}ms fps={:.1}",
            frames.len(),
            1000.0 / avg.max(0.001)
        );
    }
}

struct NymLiteApp {
    world: World,
    mesh: egui::Mesh,
    view: MapView,
    anim: Option<Anim>,
    hovered: Option<usize>,
    selected: Option<usize>,
    frame_ms: f32,
    updates: Arc<AtomicU64>,
    created: Instant,
    trace_updates: bool,
    show_list: bool,
    stress_rows: bool,
    animate_forever: bool,
    bench: Option<Bench>,
    // Daemon bridge (Phase 1).
    bridge: Option<Bridge>,
    trace: bool,
    daemon: Option<DaemonState>,
    tunnel: Option<TunnelState>,
    config: Option<Box<VpnServiceConfig>>,
    account: Option<AccountControllerState>,
    status: StatusInfo,
    last_status: Option<StatusInfo>,
}

impl NymLiteApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let world = World::load();
        let mesh = base_mesh(&world);
        println!(
            "[app] world: {} countries, {} vertices, {} triangles",
            world.countries.len(),
            world.vertex_count,
            world.triangle_count
        );

        let args: Vec<String> = std::env::args().collect();
        let updates = Arc::new(AtomicU64::new(0));
        let bench_seconds = args.iter().position(|arg| arg == "--bench").map(|i| {
            args.get(i + 1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(6.0)
        });
        if bench_seconds.is_some() {
            println!("[bench] starting");
        }

        let trace_updates = args.iter().any(|arg| arg == "--idle");
        if let Some(i) = args.iter().position(|arg| arg == "--idle") {
            let seconds = args
                .get(i + 1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(6.0);
            let updates = updates.clone();
            let ctx = cc.egui_ctx.clone();
            let spawned = Instant::now();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(seconds));
                let count = updates.load(Ordering::Relaxed);
                println!(
                    "[idle] updates={count} over {seconds:.1}s (after spawn {:.0}ms)",
                    spawned.elapsed().as_secs_f64() * 1000.0
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }

        let trace = args.iter().any(|arg| arg == "--trace")
            || std::env::var("NYMLITE_TRACE").is_ok_and(|v| !v.is_empty() && v != "0");
        let bridge = Bridge::spawn(cc.egui_ctx.clone(), trace);
        let status = status::status_info(None, None, None);

        Self {
            world,
            mesh,
            view: if bench_seconds.is_some() {
                MapView::full().zoom_at(2.8, 0.5, 0.5)
            } else {
                MapView::full()
            },
            anim: None,
            hovered: None,
            selected: None,
            frame_ms: 0.0,
            updates,
            created: Instant::now(),
            trace_updates,
            show_list: true,
            stress_rows: false,
            animate_forever: false,
            bench: bench_seconds.map(|duration| Bench {
                duration,
                start: 0.0,
                last_report: 0.0,
                pan_dir: 1.0,
                frames: Vec::with_capacity(1024),
            }),
            bridge: Some(bridge),
            trace,
            daemon: None,
            tunnel: None,
            config: None,
            account: None,
            status,
            last_status: None,
        }
    }

    /// Applies everything the bridge thread has delivered since the last
    /// frame; each daemon event queued one repaint, so nothing is polled.
    fn pump_bridge(&mut self) {
        let Some(bridge) = &self.bridge else { return };
        for event in bridge.events() {
            match event {
                BridgeEvent::Daemon(state) => {
                    if self.trace {
                        println!("[ui] daemon state: {state:?}");
                    }
                    self.daemon = Some(state);
                }
                BridgeEvent::Config(config) => {
                    if self.trace {
                        println!(
                            "[ui] config: entry={:?} exit={:?} auto_connect={} residential_exit={} datacenter_exit={}",
                            config.entry_point,
                            config.exit_point,
                            config.auto_connect,
                            config.residential_exit,
                            config.datacenter_exit
                        );
                    }
                    self.config = Some(config);
                }
                BridgeEvent::TunnelState(state) => {
                    if self.trace {
                        println!("[ui] tunnel state: {state}");
                    }
                    self.tunnel = Some(state);
                }
                BridgeEvent::AccountState(state) => {
                    if self.trace {
                        println!("[ui] account state: {state:?}");
                    }
                    self.account = Some(state);
                }
            }
        }
    }

    fn refresh_status(&mut self) {
        self.status = status::status_info(self.daemon.as_ref(), self.tunnel.as_ref(), None);
        if self.trace && self.last_status.as_ref() != Some(&self.status) {
            println!("[ui] status: {}", self.status.tooltip());
            self.last_status = Some(self.status.clone());
        }
    }

    /// Pans the zoomed map every frame so the whole transform/draw path is
    /// exercised, prints stats once per second, and closes when done.
    fn run_bench(&mut self, ctx: &egui::Context, now: f64, frame_ms: f32) {
        let Some(bench) = &mut self.bench else { return };
        if bench.start == 0.0 {
            bench.start = now;
            println!("[bench] start: {}s", bench.duration);
        }
        bench.frames.push(frame_ms);

        let before = self.view.x;
        self.view = self.view.pan_by(bench.pan_dir * 6.0, 0.0);
        if (self.view.x - before).abs() < 0.001 {
            bench.pan_dir = -bench.pan_dir;
        }

        let elapsed = now - bench.start;
        if elapsed >= bench.last_report + 1.0 {
            let report: Vec<f32> = bench.frames.drain(..).collect();
            Bench::report(&format!("t={elapsed:.1}s"), &report);
            bench.last_report = elapsed;
        }

        if elapsed >= bench.duration {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
    }

    fn animate_to(&mut self, target: MapView, now: f64) {
        let target = target.clamp();
        let same = (target.x - self.view.x).abs() < 0.01
            && (target.y - self.view.y).abs() < 0.01
            && (target.width - self.view.width).abs() < 0.01;
        if same {
            self.view = target;
            self.anim = None;
            return;
        }
        self.anim = Some(Anim {
            from: self.view,
            to: target,
            start: now,
            duration: 0.24,
        });
    }

    fn step_animation(&mut self, now: f64) {
        let Some(anim) = self.anim else { return };
        let t = (((now - anim.start) / anim.duration).clamp(0.0, 1.0)) as f32;
        let k = 1.0 - (1.0 - t).powi(3);
        self.view = MapView {
            x: anim.from.x + (anim.to.x - anim.from.x) * k,
            y: anim.from.y + (anim.to.y - anim.from.y) * k,
            width: anim.from.width + (anim.to.width - anim.from.width) * k,
            height: anim.from.height + (anim.to.height - anim.from.height) * k,
        }
        .clamp();
        if t >= 1.0 {
            self.anim = None;
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context, now: f64) {
        let retry_available = matches!(
            self.daemon,
            Some(DaemonState::Down(_) | DaemonState::AuthDenied)
        );
        let mut retry_clicked = false;

        egui::TopBottomPanel::top("top")
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_ELEVATED)
                    .inner_margin(egui::Margin::symmetric(16, 9)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("NymLite")
                            .strong()
                            .size(16.0)
                            .color(theme::ACCENT),
                    );
                    ui.add_space(4.0);
                    ui.separator();

                    let label = self
                        .hovered
                        .or(self.selected)
                        .map(|i| self.world.countries[i].name)
                        .unwrap_or("Hover a country");
                    ui.label(egui::RichText::new(label).color(theme::TEXT_2));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        retry_clicked = paint_status(ui, &self.status, retry_available);
                        ui.add_space(4.0);
                        ui.separator();

                        // View controls stay in the toolbar until the
                        // Connect/Locations screens take them over.
                        ui.label(
                            egui::RichText::new(format!("{:.1}×", self.view.zoom_factor()))
                                .monospace()
                                .color(theme::TEXT_2),
                        );
                        if ui.button("−").on_hover_text("Zoom out (-)").clicked() {
                            self.animate_to(self.view.zoom_at(1.0 / 1.4, 0.5, 0.5), now);
                        }
                        if ui.button("+").on_hover_text("Zoom in (+)").clicked() {
                            self.animate_to(self.view.zoom_at(1.4, 0.5, 0.5), now);
                        }
                        if ui.button("Fit").clicked() {
                            self.animate_to(MapView::full(), now);
                        }
                    });
                });
            });

        if retry_clicked && let Some(bridge) = &self.bridge {
            bridge.retry();
        }
    }

    fn side_list(&mut self, ctx: &egui::Context, now: f64) {
        if !self.show_list {
            return;
        }

        egui::SidePanel::right("countries")
            .resizable(true)
            .default_width(290.0)
            .width_range(220.0..=420.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_ELEVATED)
                    .inner_margin(egui::Margin::symmetric(10, 10)),
            )
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(format!("Countries ({})", self.world.countries.len()))
                        .strong()
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(if self.stress_rows {
                        "2 000 synthetic gateway rows"
                    } else {
                        "Natural Earth 110m · click to frame"
                    })
                    .small()
                    .color(theme::TEXT_DIM),
                );
                ui.add_space(6.0);

                let rows = if self.stress_rows {
                    2000
                } else {
                    self.world.countries.len()
                };
                let mut pick = None;

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, 21.0, rows, |ui, range| {
                        for row in range {
                            if self.stress_rows {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Gateway {row:04} · 10.0.{}.{} · 42 ms",
                                        row / 255 % 255,
                                        row % 255
                                    ))
                                    .monospace()
                                    .color(theme::TEXT_DIM),
                                );
                            } else {
                                let (name, selected) = {
                                    let country = &self.world.countries[row];
                                    (
                                        format!("{}  {}", country.code, country.name),
                                        self.selected == Some(row),
                                    )
                                };
                                if ui.selectable_label(selected, name).clicked() {
                                    pick = Some(row);
                                }
                            }
                        }
                    });

                if let Some(row) = pick {
                    self.selected = Some(row);
                    let target = view_for_bbox(self.world.countries[row].bbox);
                    self.animate_to(target, now);
                }
            });
    }

    fn map_panel(&mut self, ctx: &egui::Context, now: f64) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::OCEAN))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let response = ui.allocate_rect(rect, Sense::click_and_drag());
                let fit = self.view.fit(rect);

                // Wheel zoom at the cursor, clamped to the same factor range as
                // the web client (0.5 .. 2.0 per event).
                if response.hovered() {
                    let scroll = ui.input(|i| i.raw_scroll_delta.y);
                    if scroll.abs() > 0.01
                        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
                    {
                        let (fx, fy) = fit.fraction(pos, rect);
                        let factor = (scroll * 0.0018).exp().clamp(0.5, 2.0);
                        self.view = self.view.zoom_at(factor, fx, fy);
                        self.anim = None;
                    }
                }

                // Drag to pan: convert pixel delta to map units through the
                // letterboxed content size.
                if response.dragged_by(PointerButton::Primary) {
                    let delta = ui.input(|i| i.pointer.delta());
                    if fit.content.x > 0.0 && fit.content.y > 0.0 {
                        let dx = delta.x / fit.content.x * self.view.width;
                        let dy = delta.y / fit.content.y * self.view.height;
                        self.view = self.view.pan_by(-dx, -dy);
                        self.anim = None;
                    }
                }

                if response.double_clicked()
                    && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                {
                    let (fx, fy) = fit.fraction(pos, rect);
                    self.animate_to(self.view.zoom_at(1.8, fx, fy), now);
                }

                self.hovered = if response.hovered() {
                    ui.input(|i| i.pointer.hover_pos())
                        .and_then(|pos| self.world.country_at(fit.to_map(pos, self.view, rect)))
                } else {
                    None
                };
                if self.hovered.is_some() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }

                if response.clicked()
                    && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                {
                    self.selected = self.world.country_at(fit.to_map(pos, self.view, rect));
                }

                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, egui::CornerRadius::ZERO, theme::OCEAN);

                paint_grid(&painter, &self.view, fit, rect);
                self.update_mesh(fit, rect);
                painter.add(Shape::mesh(self.mesh.clone()));
                paint_outlines(
                    &painter,
                    &self.world,
                    self.hovered,
                    self.selected,
                    &self.view,
                    fit,
                    rect,
                );

                painter.text(
                    rect.left_bottom() + vec2(12.0, -10.0),
                    Align2::LEFT_BOTTOM,
                    format!(
                        "{:.1}× · {} countries · {} tris",
                        self.view.zoom_factor(),
                        self.world.countries.len(),
                        self.world.triangle_count
                    ),
                    FontId::proportional(11.0),
                    theme::TEXT_DIM,
                );
            });
    }

    fn update_mesh(&mut self, fit: MapFit, rect: Rect) {
        let view = self.view;
        let selected = self.selected;
        let hovered = self.hovered;
        let mut index = 0usize;

        for (country_index, country) in self.world.countries.iter().enumerate() {
            let color = if selected == Some(country_index) {
                theme::LAND_SELECTED
            } else if hovered == Some(country_index) {
                theme::LAND_HOVER
            } else {
                theme::LAND
            };

            for ring in &country.rings {
                for point in ring {
                    let vertex = &mut self.mesh.vertices[index];
                    vertex.pos = fit.to_screen(*point, view, rect);
                    vertex.color = color;
                    index += 1;
                }
            }
        }

        debug_assert_eq!(index, self.mesh.vertices.len());
    }

    fn handle_keys(&mut self, ctx: &egui::Context, now: f64) {
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }

        let (plus, minus, home, left, right, up, down, escape) = ctx.input(|i| {
            (
                i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals),
                i.key_pressed(Key::Minus),
                i.key_pressed(Key::Num0),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Escape),
            )
        });

        if plus {
            self.animate_to(self.view.zoom_at(1.4, 0.5, 0.5), now);
        }
        if minus {
            self.animate_to(self.view.zoom_at(1.0 / 1.4, 0.5, 0.5), now);
        }
        if home {
            self.animate_to(MapView::full(), now);
        }
        if left {
            self.view = self.view.pan_by(-self.view.width * 0.12, 0.0);
            self.anim = None;
        }
        if right {
            self.view = self.view.pan_by(self.view.width * 0.12, 0.0);
            self.anim = None;
        }
        if up {
            self.view = self.view.pan_by(0.0, -self.view.height * 0.12);
            self.anim = None;
        }
        if down {
            self.view = self.view.pan_by(0.0, self.view.height * 0.12);
            self.anim = None;
        }
        if escape {
            self.selected = None;
        }
    }

    fn hover_tooltip(&self, ctx: &egui::Context) {
        let (Some(country_index), Some(pointer)) =
            (self.hovered, ctx.input(|i| i.pointer.hover_pos()))
        else {
            return;
        };

        egui::Area::new(egui::Id::new("country-tip"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pointer + vec2(14.0, 18.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(theme::SURFACE_2)
                    .stroke(Stroke::new(1.0_f32, theme::LINE_STRONG))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(self.world.countries[country_index].name)
                                .color(theme::TEXT),
                        );
                    });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_ELEVATED)
                    .inner_margin(egui::Margin::symmetric(16, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Drag to pan · Wheel to zoom · Double-click to zoom · +/-/0/arrows · Esc clears",
                        )
                        .small()
                        .color(theme::TEXT_DIM),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "updates: {}",
                                    self.updates.load(Ordering::Relaxed)
                                ))
                                    .small()
                                    .monospace()
                                    .color(theme::TEXT_DIM),
                            );
                            ui.separator();
                            ui.label(
                                egui::RichText::new(format!("{:.2} ms", self.frame_ms))
                                    .small()
                                    .monospace()
                                    .color(theme::TEXT_DIM),
                            );
                            if self.animate_forever && self.frame_ms > 0.0 {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{:.0} fps",
                                        1000.0 / self.frame_ms
                                    ))
                                    .small()
                                    .monospace()
                                    .color(theme::ACCENT),
                                );
                            }
                            ui.separator();
                            ui.checkbox(&mut self.show_list, "List")
                                .on_hover_text("Show the virtualised country/gateway list");
                            ui.checkbox(&mut self.stress_rows, "2k rows")
                                .on_hover_text("Stress the virtualised list with 2000 synthetic rows");
                            ui.checkbox(&mut self.animate_forever, "Animate")
                                .on_hover_text("Repaint continuously to measure sustained frame rate");
                        },
                    );
                });
            });
    }
}

/// Draws the top-bar status: tone-coloured dot (pulsing while busy), label,
/// and a Retry action when the daemon is unreachable. Returns true when Retry
/// was clicked.
fn paint_status(ui: &mut egui::Ui, status: &StatusInfo, retry_available: bool) -> bool {
    let mut retry_clicked = false;

    let group = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;

        let (dot_color, (ring_r, ring_g, ring_b)) = match status.tone {
            Tone::Ok => (theme::ACCENT, (20u8, 231u8, 111u8)),
            Tone::Warn => (theme::WARN, (242, 184, 75)),
            Tone::Err => (theme::DANGER, (255, 107, 107)),
        };

        // Legacy CSS pulse: 1.4 s ease-in-out between opacity 1 and 0.35.
        let opacity = if status.pulse {
            let phase = (ui.input(|i| i.time) / 1.4).fract() as f32;
            let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
            1.0 - 0.65 * wave
        } else {
            1.0
        };

        let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        let center = rect.center();
        ui.painter().circle_filled(
            center,
            7.0,
            Color32::from_rgba_unmultiplied(ring_r, ring_g, ring_b, (31.0 * opacity) as u8),
        );
        ui.painter()
            .circle_filled(center, 4.0, dot_color.gamma_multiply(opacity));

        ui.add(
            egui::Label::new(
                egui::RichText::new(status.label)
                    .size(12.0)
                    .color(theme::TEXT_DIM),
            )
            .selectable(false),
        );

        if retry_available {
            let retry = egui::Button::new(
                egui::RichText::new("Retry")
                    .size(12.0)
                    .strong()
                    .underline()
                    .color(theme::ACCENT_STRONG),
            )
            .frame(false);
            if ui
                .add(retry)
                .on_hover_text("Reconnect to the VPN service")
                .clicked()
            {
                retry_clicked = true;
            }
        }
    });

    group.response.on_hover_text(status.tooltip());
    retry_clicked
}

impl eframe::App for NymLiteApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let previous = self.updates.fetch_add(1, Ordering::Relaxed);
        if previous == 0 {
            println!(
                "[app] first update {:.0}ms after app::new",
                self.created.elapsed().as_secs_f64() * 1000.0
            );
        }
        if self.trace_updates && previous < 40 {
            println!(
                "[update] #{:<2} at {:.0}ms",
                previous + 1,
                self.created.elapsed().as_secs_f64() * 1000.0
            );
        }

        let dt = ctx.input(|i| i.stable_dt);
        if dt > 0.0 {
            let ms = dt * 1000.0;
            self.frame_ms = if previous <= 1 {
                ms
            } else {
                self.frame_ms * 0.9 + ms * 0.1
            };
        }

        let (now, frame_dt) = ctx.input(|i| (i.time, i.unstable_dt));

        self.pump_bridge();
        self.refresh_status();

        if self.bench.is_some() {
            // `run_bench` requests the next repaint and closes the viewport
            // once the requested duration has elapsed.
            self.run_bench(ctx, now, frame_dt * 1000.0);
        }

        self.step_animation(now);
        self.handle_keys(ctx, now);
        self.top_bar(ctx, now);
        self.side_list(ctx, now);
        self.status_bar(ctx);
        self.map_panel(ctx, now);
        self.hover_tooltip(ctx);

        if self.anim.is_some() || self.animate_forever {
            ctx.request_repaint();
        } else if self.status.pulse {
            // Only the status dot is animating: repaint at ~20 fps rather
            // than at display refresh rate, and not at all once it settles.
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

fn base_mesh(world: &World) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(world.vertex_count);
    mesh.indices.reserve(world.triangle_count * 3);

    for country in &world.countries {
        let base = mesh.vertices.len() as u32;
        for ring in &country.rings {
            for _ in ring {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::ZERO,
                    uv: egui::epaint::WHITE_UV,
                    color: Color32::WHITE,
                });
            }
        }
        for triangle in &country.tris {
            mesh.add_triangle(base + triangle[0], base + triangle[1], base + triangle[2]);
        }
    }

    mesh
}

fn paint_grid(painter: &egui::Painter, view: &MapView, fit: MapFit, rect: Rect) {
    let stroke = Stroke::new(0.7_f32, theme::GRID);

    for lat in [-30.0_f32, 0.0, 30.0, 60.0] {
        let y = map::lat_to_y(lat);
        painter.add(Shape::line_segment(
            [
                fit.to_screen(pos2(0.0, y), *view, rect),
                fit.to_screen(pos2(map::MAP_WIDTH, y), *view, rect),
            ],
            stroke,
        ));
    }

    for lon in (-150..=150).step_by(30) {
        let x = map::lon_to_x(lon as f32);
        painter.add(Shape::line_segment(
            [
                fit.to_screen(pos2(x, 0.0), *view, rect),
                fit.to_screen(pos2(x, map_height()), *view, rect),
            ],
            stroke,
        ));
    }
}

fn paint_outlines(
    painter: &egui::Painter,
    world: &World,
    hovered: Option<usize>,
    selected: Option<usize>,
    view: &MapView,
    fit: MapFit,
    rect: Rect,
) {
    let base = Stroke::new(0.55_f32, theme::COUNTRY_STROKE);
    for country in &world.countries {
        for ring in &country.rings {
            let points: Vec<Pos2> = ring
                .iter()
                .map(|point| fit.to_screen(*point, *view, rect))
                .collect();
            painter.add(Shape::closed_line(points, base));
        }
    }

    let highlights = [
        (hovered, Stroke::new(1.0_f32, theme::COUNTRY_STROKE_HOVER)),
        (
            selected,
            Stroke::new(1.2_f32, theme::COUNTRY_STROKE_SELECTED),
        ),
    ];

    for (country_index, stroke) in highlights {
        let Some(country_index) = country_index else {
            continue;
        };
        for ring in &world.countries[country_index].rings {
            let points: Vec<Pos2> = ring
                .iter()
                .map(|point| fit.to_screen(*point, *view, rect))
                .collect();
            painter.add(Shape::closed_line(points, stroke));
        }
    }
}
