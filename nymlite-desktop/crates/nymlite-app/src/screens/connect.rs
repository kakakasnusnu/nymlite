//! Connect screen, ported from `nym-vpn-app/src/screens/Connect.tsx`.
//!
//! Layout follows the legacy CSS:
//! - a static map stage (`connect-stage`) framing the entry/exit markers with
//!   `view_for_points`, a dashed route arc and clickable entry/exit pins
//!   (pan/zoom/fit interaction belongs only to the Locations map);
//! - a centred glass card (`connect-card`, 740 px max) docked over the bottom
//!   of the stage with live status, progress/error, entry/exit route cards,
//!   the Connect/Disconnect action and the WireGuard/Mixnet segmented mode
//!   switch.
//!
//! Repaint policy: while the tunnel is connected and this screen is visible,
//! the session timer ticks once per wall-clock second (the live route arc
//! advances on the same tick). The busy spinner and pulsing status states tick
//! at ~20 fps only while active. Otherwise no steady repaint happens on this
//! screen; disconnected idle draws no frames beyond daemon/bridge events.

use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Id, Painter, Pos2, Rect, Sense, Shadow,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use nym_vpn_lib_types::{EntryPoint, EstablishConnectionState, Gateway, TunnelState};

use crate::app::{NymLiteApp, RouteKey};
use crate::bridge::ExitClass;
use crate::flags::FlagAtlas;
use crate::icons::{Icon, paint_icon};
use crate::map::{self, MapView, view_for_points};
use crate::nodes::{
    self, Hop, NodeClass, NodeKind, PowerAction, RouteDisplay, RouteMarker, TunnelKind, VpnMode,
};
use crate::status;
use crate::theme;
use crate::widgets::{
    self,
    badges::{self, BadgeTone, DotTone},
    buttons, segmented, tooltips,
};

const CARD_PAD_X: f32 = 18.0;
const CARD_PAD_TOP: f32 = 16.0;
const CARD_PAD_BOTTOM: f32 = 14.0;
const HEAD_H: f32 = 24.0;
const SUB_GAP: f32 = 2.0;
const SUB_H: f32 = 18.0;
const ROUTE_MARGIN: f32 = 12.0;
const ROUTE_CARD_H: f32 = 86.0;
const CTA_MARGIN: f32 = 12.0;
const CTA_H: f32 = 46.0;
const MODE_MARGIN: f32 = 12.0;
const MODE_RULE_AND_PAD: f32 = 12.0; // 1px border + 11px padding-top
const ERROR_MARGIN: f32 = 10.0;
const ERROR_STRONG: &str = "Could not establish the tunnel.";
/// Gap kept around each marker centre: the dashed route starts and ends
/// outside the pin's halo, so no isolated leading dash reads as a stray stem
/// between the marker and its circle.
const ROUTE_MARKER_CLEARANCE: f32 = 12.0;
const CONNECT_MAP_ID: &str = "connect-map";
const MAP_HINT: &str =
    "Pick an entry and exit location — or connect and the map will show the route chosen for you.";
const MODE_OPTIONS: [&str; 2] = ["WireGuard", "Mixnet"];

/// Owned snapshot of everything the Connect card needs, taken before the UI
/// closures borrow `app` mutably for map interaction and commands.
struct Snapshot {
    mode: VpnMode,
    kind: TunnelKind,
    progress: Option<EstablishConnectionState>,
    connected_at_ms: Option<i64>,
    exit_endpoint: Option<String>,
    entry: RouteDisplay,
    exit: RouteDisplay,
    entry_pinned: bool,
    exit_pinned: bool,
    exit_class: Option<NodeClass>,
    exit_class_only: Option<ExitClass>,
    entry_marker: Option<RouteMarker>,
    exit_marker: Option<RouteMarker>,
    error: Option<String>,
}

fn take_snapshot(app: &NymLiteApp) -> Option<Snapshot> {
    let config = app.config.as_ref()?;
    let mode = VpnMode::from_config(config);
    let kind = nodes::tunnel_kind(app.tunnel.as_ref());
    let live = nodes::live_gateways(app.tunnel.as_ref());

    let entry_gateways = app.gateways_for(mode.gateway_type(Hop::Entry));
    let exit_gateways = app.gateways_for(mode.gateway_type(Hop::Exit));
    let recent = app.recent_for(mode.tunnel_type());

    let entry_actual: Option<&Gateway> = live
        .entry
        .and_then(|info| nodes::find_gateway(entry_gateways, &info.id));
    let exit_actual: Option<&Gateway> = live
        .exit
        .and_then(|info| nodes::find_gateway(exit_gateways, &info.id));

    let entry_view = nodes::resolve_entry(&config.entry_point, entry_gateways);
    let exit_view = nodes::resolve_exit(&config.exit_point, exit_gateways);

    let entry = nodes::describe_route(Some(&entry_view), entry_actual);
    let exit = nodes::describe_route(Some(&exit_view), exit_actual);

    let entry_pinned = matches!(config.entry_point, EntryPoint::Gateway { .. });
    let exit_pinned = exit_view.kind == NodeKind::Gateway;
    let exit_class = if exit_pinned {
        exit_view.gateway.map(nodes::gateway_class)
    } else {
        None
    };
    let exit_class_only = if !exit_pinned
        && !app.exit_class_pref.is_any()
        && matches!(
            exit_view.kind,
            NodeKind::Auto | NodeKind::Country | NodeKind::Region
        ) {
        Some(app.exit_class_pref)
    } else {
        None
    };

    let entry_marker = nodes::resolve_marker(
        Hop::Entry,
        &entry_view,
        entry_gateways,
        live.entry,
        recent.and_then(|r| r.entry.first()),
    );
    let exit_marker = nodes::resolve_marker(
        Hop::Exit,
        &exit_view,
        exit_gateways,
        live.exit,
        recent.and_then(|r| r.exit.first()),
    );

    let progress = match app.tunnel.as_ref() {
        Some(TunnelState::Connecting { state, .. }) => Some(*state),
        _ => None,
    };
    let error = match app.tunnel.as_ref() {
        Some(TunnelState::Error(reason)) => Some(status::describe_tunnel_error(reason)),
        _ => app.tunnel_error.clone(),
    };

    Some(Snapshot {
        mode,
        kind,
        progress,
        connected_at_ms: live.connected_at_ms,
        exit_endpoint: live.exit_endpoint,
        entry,
        exit,
        entry_pinned,
        exit_pinned,
        exit_class,
        exit_class_only,
        entry_marker,
        exit_marker,
        error,
    })
}

pub fn show(app: &mut NymLiteApp, ctx: &egui::Context, now: f64) {
    let Some(snap) = take_snapshot(app) else {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG))
            .show(ctx, |_ui| {});
        return;
    };

    // Route key: when entry/exit markers change, frame them like the legacy
    // connect map. The Connect map is static (no manual pan/zoom); Locations
    // owns those interactions.
    let route_key: RouteKey = (
        snap.entry_marker.as_ref().map(|m| (m.lat, m.lon, m.ghost)),
        snap.exit_marker.as_ref().map(|m| (m.lat, m.lon, m.ghost)),
    );
    let marker_points: Vec<Pos2> = [snap.entry_marker.as_ref(), snap.exit_marker.as_ref()]
        .into_iter()
        .flatten()
        .map(|m| map::project(m.lat as f32, m.lon as f32))
        .collect();
    let target_view = view_for_points(&marker_points);
    if app.connect_route_key != Some(route_key) {
        app.connect_route_key = Some(route_key);
        let from = app.connect_view.unwrap_or_else(MapView::full);
        app.animate_connect_to(from, target_view, now);
    }
    let view = app.connect_view.unwrap_or(target_view);

    let mut picked_hop: Option<Hop> = None;
    let mut picked_mode: Option<VpnMode> = None;
    let mut power_click: Option<PowerAction> = None;

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            let painter = ui.painter().clone();
            painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);

            // Subtle legacy page glow behind the map (`styles.css` .main
            // radial-gradient: 900px 420px at 50% -10%, fading to transparent).
            paint_page_glow(
                &painter,
                pos2(rect.center().x, rect.top() - 90.0),
                540.0,
                Color32::from_rgba_unmultiplied(20, 231, 111, 14),
            );

            // ── card geometry (needed before the map stage) ────────────────
            let seg_options: [&str; 2] = MODE_OPTIONS;
            let seg_size = segmented::segmented_size(&painter, &seg_options);
            let card_w = ((rect.width() - 48.0).max(0.0)).min(theme::CONNECT_CARD_WIDTH);
            let content_w = (card_w - CARD_PAD_X * 2.0).max(0.0);
            let error_h = snap
                .error
                .as_deref()
                .map(|text| badges::error_banner_height(&painter, content_w, ERROR_STRONG, text))
                .unwrap_or(0.0);
            let mut content_h = HEAD_H + SUB_GAP + SUB_H;
            if snap.error.is_some() {
                content_h += ERROR_MARGIN + error_h;
            }
            content_h += ROUTE_MARGIN + ROUTE_CARD_H;
            content_h += CTA_MARGIN + CTA_H;
            content_h += MODE_MARGIN + MODE_RULE_AND_PAD + seg_size.y;
            let card_h = CARD_PAD_TOP + content_h + CARD_PAD_BOTTOM;
            let card_bottom = rect.bottom() - 20.0;
            let card_top = card_bottom - card_h;
            let card_rect = Rect::from_min_size(
                pos2(rect.center().x - card_w * 0.5, card_top),
                vec2(card_w, card_h),
            );

            // ── map stage ──────────────────────────────────────────────────
            let stage_bottom = (card_top + 10.0).max(rect.top());
            let stage_h = (stage_bottom - rect.top()).max(0.0);
            let max_w = (rect.width() - 32.0)
                .max(0.0)
                .min(theme::CONNECT_MAP_MAX_WIDTH);
            let max_h = (stage_h - 4.0).max(0.0);
            let mut map_w = max_w;
            let mut map_h = map_w / map::map_aspect();
            if map_h > max_h && map_h > 0.0 {
                map_h = max_h;
                map_w = map_h * map::map_aspect();
            }
            let map_center = pos2(rect.center().x, rect.top() + 4.0 + max_h * 0.5);
            let map_rect = Rect::from_center_size(map_center, vec2(map_w, map_h));
            let map_ok = map_rect.width() > 1.0 && map_rect.height() > 1.0;

            // Baseline marker positions for hit-testing and painting.
            let (entry_pos, exit_pos) = markers_screen_points(
                map_rect,
                view,
                snap.entry_marker.as_ref(),
                snap.exit_marker.as_ref(),
            );
            let pointer_near_marker = |pos: Pos2| {
                let near = |m: Option<Pos2>| m.is_some_and(|p| p.distance(pos) <= 18.0);
                near(entry_pos) || near(exit_pos)
            };

            let map_response = if map_ok {
                Some(ui.interact(map_rect, Id::new(CONNECT_MAP_ID), connect_map_sense()))
            } else {
                None
            };

            // Hover + click (country selection) use the frame's base view.
            let pointer = ui.input(|i| i.pointer.hover_pos());
            let map_hovered = map_response.as_ref().is_some_and(|r| r.hovered())
                && pointer.is_some_and(|p| !card_rect.contains(p));
            app.hovered = if map_ok && map_hovered {
                pointer.and_then(|pos| {
                    if pointer_near_marker(pos) {
                        None
                    } else {
                        let fit = view.fit(map_rect);
                        app.world.country_at(fit.to_map(pos, view, map_rect))
                    }
                })
            } else {
                None
            };
            if app.hovered.is_some() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }

            if map_ok
                && let Some(resp) = map_response.as_ref()
                && resp.clicked()
                && !ptr_primary_dragged(ui)
                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                && !pointer_near_marker(pos)
            {
                let fit = view.fit(map_rect);
                app.selected = app.world.country_at(fit.to_map(pos, view, map_rect));
            }

            // Escape clears the country selection. Pan, zoom, double-click,
            // +/-/0 and arrow shortcuts are intentionally absent here: the
            // Connect map only auto-frames the entry/exit route.
            if ctx.memory(|m| m.focused().is_none())
                && ctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                app.selected = None;
            }

            // Draw the world, route arc and markers.
            if map_ok {
                app.paint_world(&painter, map_rect, view, app.hovered, app.selected, true);
                if let (Some(from), Some(to)) = (entry_pos, exit_pos) {
                    paint_route_arc(
                        &painter,
                        from,
                        to,
                        map_rect,
                        snap.kind == TunnelKind::Connected,
                        now,
                    );
                }
                if let (Some(marker), Some(pos)) = (snap.entry_marker.as_ref(), entry_pos) {
                    if paint_marker(ui, &painter, pos, Hop::Entry, marker.ghost) {
                        picked_hop = Some(Hop::Entry);
                    }
                }
                if let (Some(marker), Some(pos)) = (snap.exit_marker.as_ref(), exit_pos) {
                    if paint_marker(ui, &painter, pos, Hop::Exit, marker.ghost) {
                        picked_hop = Some(Hop::Exit);
                    }
                }
            }

            // Map hint pill when neither marker is available.
            if entry_pos.is_none() && exit_pos.is_none() {
                paint_map_hint(&painter, rect, stage_bottom);
            }

            // ── dock card ──────────────────────────────────────────────────
            painter.add(
                Shadow {
                    offset: [0, 22],
                    blur: 60,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 128),
                }
                .as_shape(card_rect, CornerRadius::same(theme::RADIUS_CARD)),
            );
            painter.rect(
                card_rect,
                CornerRadius::same(theme::RADIUS_CARD),
                theme::CARD_GLASS,
                Stroke::new(1.0_f32, theme::LINE_STRONG),
                StrokeKind::Inside,
            );

            let content_left = card_rect.left() + CARD_PAD_X;
            let content_right = card_rect.right() - CARD_PAD_X;

            // State head: dot + label (+ live timer).
            let mut y = card_rect.top() + CARD_PAD_TOP;
            let head_center_y = y + HEAD_H * 0.5;
            let now_ms = NymLiteApp::now_ms();
            let state_font = theme::font(theme::FONT_CONNECT_STATE);
            let label = nodes::power_label(snap.kind);
            let label_w = widgets::text_width(&painter, label, state_font.clone());
            let timer = if snap.kind == TunnelKind::Connected {
                let at = snap.connected_at_ms.unwrap_or(now_ms);
                let text = nodes::format_duration(now_ms - at);
                let width = widgets::text_width(&painter, &text, theme::mono(theme::FONT_SM));
                Some((text, width))
            } else {
                None
            };
            let timer_w = timer
                .as_ref()
                .map(|(_, w)| 4.0 + 13.0 + 5.0 + *w)
                .unwrap_or(0.0);
            let head_gap = 9.0;
            let group_w = 8.0
                + head_gap
                + label_w
                + timer.as_ref().map(|_| head_gap + timer_w).unwrap_or(0.0);
            let group_left = card_rect.center().x - group_w * 0.5;

            let (dot_tone, dot_pulse) = match nodes::power_dot(snap.kind) {
                nodes::PowerDot::Neutral => (DotTone::Neutral, false),
                nodes::PowerDot::Ok => (DotTone::Ok, false),
                nodes::PowerDot::WarnPulse => (DotTone::Warn, true),
                nodes::PowerDot::Err => (DotTone::Err, false),
                nodes::PowerDot::Warn => (DotTone::Warn, false),
            };
            badges::paint_dot(
                &painter,
                pos2(group_left + 4.0, head_center_y),
                dot_tone,
                dot_pulse,
                now,
            );
            let label_x = group_left + 8.0 + head_gap;
            painter.text(
                pos2(label_x, head_center_y),
                Align2::LEFT_CENTER,
                label,
                state_font,
                theme::TEXT,
            );
            if let Some((timer_text, timer_text_w)) = timer {
                let timer_left = label_x + label_w + head_gap + 4.0;
                let color = theme::TEXT_DIM;
                let clock_center = pos2(timer_left + 13.0 * 0.5, head_center_y);
                paint_icon(
                    &painter,
                    clock_center,
                    13.0,
                    Icon::Clock,
                    color,
                    1.8 * 13.0 / 24.0,
                );
                painter.text(
                    pos2(timer_left + 13.0 + 5.0, head_center_y),
                    Align2::LEFT_CENTER,
                    timer_text,
                    theme::mono(theme::FONT_SM),
                    color,
                );
                let _ = timer_text_w;
            }
            y += HEAD_H;

            // Sub status line.
            y += SUB_GAP;
            let sub = nodes::power_sub(
                snap.kind,
                snap.mode,
                snap.progress,
                snap.exit_endpoint.as_deref(),
            );
            let sub_color = if snap.kind == TunnelKind::Connected {
                theme::ACCENT_STRONG
            } else {
                theme::TEXT_DIM
            };
            let sub_shown = widgets::truncate_text(&painter, &sub, theme::font(12.5), content_w);
            painter.text(
                pos2(card_rect.center().x, y + SUB_H * 0.5),
                Align2::CENTER_CENTER,
                sub_shown,
                theme::font(12.5),
                sub_color,
            );
            y += SUB_H;

            // Error banner.
            if let Some(error) = snap.error.as_deref() {
                y += ERROR_MARGIN;
                let banner = Rect::from_min_size(pos2(content_left, y), vec2(content_w, error_h));
                badges::paint_error_banner(&painter, banner, ERROR_STRONG, error);
                y += error_h;
            }

            // Route switch: entry card | chevron | exit card.
            y += ROUTE_MARGIN;
            let gap = 8.0;
            let join_w = 30.0;
            let side_w = ((content_w - join_w - gap * 2.0) * 0.5).max(0.0);
            let entry_rect = Rect::from_min_size(pos2(content_left, y), vec2(side_w, ROUTE_CARD_H));
            let join_rect = Rect::from_min_size(
                pos2(entry_rect.right() + gap, y),
                vec2(join_w, ROUTE_CARD_H),
            );
            let exit_rect =
                Rect::from_min_size(pos2(join_rect.right() + gap, y), vec2(side_w, ROUTE_CARD_H));

            let flags = app.flags.as_ref();
            let entry_meta = RouteMeta {
                pinned: snap.entry_pinned,
                class_badge: None,
                class_only: None,
            };
            let exit_meta = RouteMeta {
                pinned: snap.exit_pinned,
                class_badge: snap.exit_class,
                class_only: snap.exit_class_only,
            };
            if paint_route_side(
                ui,
                &painter,
                entry_rect,
                Hop::Entry,
                &snap.entry,
                entry_meta,
                flags,
            ) {
                picked_hop = Some(Hop::Entry);
            }
            // Join chevron.
            paint_icon(
                &painter,
                join_rect.center(),
                17.0,
                Icon::ChevronRight,
                theme::TEXT_DIM,
                1.8 * 17.0 / 24.0,
            );
            if paint_route_side(
                ui,
                &painter,
                exit_rect,
                Hop::Exit,
                &snap.exit,
                exit_meta,
                flags,
            ) {
                picked_hop = Some(Hop::Exit);
            }
            y += ROUTE_CARD_H;

            // Connect / Disconnect action.
            y += CTA_MARGIN;
            let cta_rect = Rect::from_min_size(pos2(content_left, y), vec2(content_w, CTA_H));
            let stop = nodes::is_stop(snap.kind);
            let busy = app.busy_connect;
            let action_label = nodes::action_label(snap.kind, busy);
            let enabled = nodes::action_enabled(snap.kind, busy);
            let response =
                buttons::connect_action_at(ui, cta_rect, action_label, stop, !enabled, busy, now);
            if response.clicked() {
                power_click = Some(nodes::power_action(snap.kind, busy));
            }
            y += CTA_H;

            // Mode segmented control.
            y += MODE_MARGIN;
            painter.line_segment(
                [pos2(content_left, y), pos2(content_right, y)],
                Stroke::new(1.0_f32, theme::LINE),
            );
            y += MODE_RULE_AND_PAD;
            let selected_mode = match snap.mode {
                VpnMode::Wg => 0,
                VpnMode::Mixnet => 1,
            };
            let seg_rect =
                Rect::from_min_size(pos2(card_rect.center().x - seg_size.x * 0.5, y), seg_size);
            if let Some(index) = segmented::segmented_at(
                ui,
                "connect-mode",
                seg_rect,
                &seg_options,
                selected_mode,
                false,
            ) {
                picked_mode = Some(if index == 1 {
                    VpnMode::Mixnet
                } else {
                    VpnMode::Wg
                });
            }
            let _ = y;
        });

    // Apply UI actions after painting.
    if let Some(action) = power_click {
        match action {
            PowerAction::Connect => app.connect(),
            PowerAction::Disconnect => app.disconnect(),
            PowerAction::None => {}
        }
    }
    if let Some(mode) = picked_mode {
        app.set_mode(mode);
    }
    if let Some(hop) = picked_hop {
        app.open_locations(hop);
    }

    // Keepalive repaint policy: while connected the session timer (and the
    // live arc dash phase) tick once per wall-clock second. No other steady
    // repaint happens on this screen; the busy spinner ticks at ~20 fps only
    // while a connect/disconnect command is in flight.
    if snap.kind == TunnelKind::Connected {
        let ms = NymLiteApp::now_ms();
        let wait = (1000 - ms.rem_euclid(1000)).max(1) as u64;
        ctx.request_repaint_after(Duration::from_millis(wait));
    }
    if app.busy_connect {
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

/// The Connect map surface only accepts clicks (country focus) and hover
/// (selection/tooltip); pan and zoom input must never be wired here.
fn connect_map_sense() -> Sense {
    Sense::click()
}

/// Soft radial page glow matching the legacy `radial-gradient(...) transparent
/// 70%` falloff. Painted as a two-ring triangle fan with per-vertex alpha so
/// the edge fades out instead of banding (a single `circle_filled` showed a
/// hard rim on the glow).
fn paint_page_glow(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    if radius <= 0.0 {
        return;
    }
    let segments = 24;
    let alpha_at = |ring: f32| -> u8 { (color.a() as f32 * (1.0 - ring) * (1.0 - ring)) as u8 };
    let mut mesh = egui::Mesh::default();
    // Center vertex (ring 0, full alpha).
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: egui::epaint::WHITE_UV,
        color: Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha_at(0.0)),
    });
    // Two rings at 45% and 100% of the radius, fading to fully transparent.
    for ring in [0.45_f32, 1.0] {
        let alpha = alpha_at(ring);
        for i in 0..segments {
            let angle = std::f32::consts::TAU * i as f32 / segments as f32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: center + vec2(angle.cos() * radius * ring, angle.sin() * radius * ring),
                uv: egui::epaint::WHITE_UV,
                color: Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
            });
        }
    }
    for i in 0..segments {
        let ring1 = 1 + i;
        let ring1_next = 1 + (i + 1) % segments;
        let ring2 = 1 + segments + i;
        let ring2_next = 1 + segments + (i + 1) % segments;
        mesh.add_triangle(0, ring1, ring1_next);
        mesh.add_triangle(ring1, ring2_next, ring1_next);
        mesh.add_triangle(ring1, ring2, ring2_next);
    }
    painter.add(mesh);
}

fn ptr_primary_dragged(ui: &Ui) -> bool {
    ui.input(|i| i.pointer.primary_down() && i.pointer.is_decidedly_dragging())
}

/// Projects the entry/exit markers into `map_rect` using the legacy
/// `toViewPercent` math and nudges overlapping markers apart by 1.8%.
fn markers_screen_points(
    map_rect: Rect,
    view: MapView,
    entry: Option<&RouteMarker>,
    exit: Option<&RouteMarker>,
) -> (Option<Pos2>, Option<Pos2>) {
    if map_rect.width() <= 0.0
        || map_rect.height() <= 0.0
        || view.width <= 0.0
        || view.height <= 0.0
    {
        return (None, None);
    }
    let to_pct = |marker: &RouteMarker| -> (f32, f32) {
        let p = map::project(marker.lat as f32, marker.lon as f32);
        (
            (p.x - view.x) / view.width * 100.0,
            (p.y - view.y) / view.height * 100.0,
        )
    };
    let mut entry_pct = entry.map(to_pct);
    let mut exit_pct = exit.map(to_pct);
    if let (Some(a), Some(b)) = (entry_pct, exit_pct)
        && (a.0 - b.0).abs() < 2.0
        && (a.1 - b.1).abs() < 2.0
    {
        entry_pct = Some(((a.0 - 1.8).max(1.0), a.1));
        exit_pct = Some(((b.0 + 1.8).min(99.0), b.1));
    }
    let to_screen = |(px, py): (f32, f32)| {
        pos2(
            map_rect.left() + px / 100.0 * map_rect.width(),
            map_rect.top() + py / 100.0 * map_rect.height(),
        )
    };
    (entry_pct.map(to_screen), exit_pct.map(to_screen))
}

/// Builds the dashed route segments between `from` and `to`. The curve is
/// trimmed by [`ROUTE_MARKER_CLEARANCE`] at both ends and the dash pattern is
/// anchored to the trimmed arc, so the first/last dash is always a full 2 px
/// dash well clear of the marker's dot/halo (no isolated leading dash reading
/// like a stray stem between the marker and its circle).
fn route_dash_segments(
    from: Pos2,
    to: Pos2,
    map_rect: Rect,
    live: bool,
    now: f64,
) -> Vec<(Pos2, Pos2, f32)> {
    let w = map_rect.width();
    let h = map_rect.height();
    if w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let x1 = (from.x - map_rect.left()) / w * 100.0;
    let y1 = (from.y - map_rect.top()) / h * 100.0;
    let x2 = (to.x - map_rect.left()) / w * 100.0;
    let y2 = (to.y - map_rect.top()) / h * 100.0;
    let cx = (x1 + x2) * 0.5;
    let lift = ((x2 - x1).abs() * 0.22 + (y2 - y1).abs() * 0.2).clamp(5.0, 20.0);
    let cy = (y1.min(y2) - lift).max(2.0);
    let ctrl = pos2(
        map_rect.left() + cx / 100.0 * w,
        map_rect.top() + cy / 100.0 * h,
    );

    let approx_len = from.distance(to) * 1.2 + 8.0;
    let steps = ((approx_len / 1.25) as usize).clamp(24, 240);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let a = mt * mt;
        let b = 2.0 * mt * t;
        let c = t * t;
        pts.push(pos2(
            a * from.x + b * ctrl.x + c * to.x,
            a * from.y + b * ctrl.y + c * to.y,
        ));
    }

    // Cumulative arc length along the sampled curve.
    let mut lengths = Vec::with_capacity(pts.len());
    let mut total = 0.0f32;
    lengths.push(0.0);
    for pair in pts.windows(2) {
        total += pair[0].distance(pair[1]);
        lengths.push(total);
    }
    let visible_end = total - ROUTE_MARKER_CLEARANCE;
    if visible_end <= ROUTE_MARKER_CLEARANCE {
        return Vec::new();
    }

    // CSS route-flow: stroke-dashoffset -16 over 1.1s with a 2/6 dash pattern.
    let phase = if live {
        (now / 1.1 * 16.0).rem_euclid(8.0) as f32
    } else {
        0.0
    };
    let mut dashes = Vec::new();
    for i in 0..steps {
        let s0 = lengths[i];
        let s1 = lengths[i + 1];
        let mid = (s0 + s1) * 0.5;
        let rel = mid - ROUTE_MARKER_CLEARANCE - phase;
        let dash_start = ROUTE_MARKER_CLEARANCE + phase + (rel / 8.0).floor() * 8.0;
        let dash_end = dash_start + 2.0;
        if s0 >= ROUTE_MARKER_CLEARANCE
            && s1 <= visible_end
            && dash_start >= ROUTE_MARKER_CLEARANCE
            && dash_end <= visible_end
            && mid >= dash_start
            && mid < dash_end
        {
            let t = (mid / total).clamp(0.0, 1.0);
            dashes.push((pts[i], pts[i + 1], t));
        }
    }
    dashes
}

/// Dashed, gradient route arc with the legacy `route-flow` dash animation
/// while connected.
fn paint_route_arc(painter: &Painter, from: Pos2, to: Pos2, map_rect: Rect, live: bool, now: f64) {
    for (a, b, t) in route_dash_segments(from, to, map_rect, live, now) {
        let color = gradient_color(t);
        painter.line_segment([a, b], Stroke::new(2.0_f32, color));
    }
}

fn gradient_color(t: f32) -> Color32 {
    let a = theme::ACCENT;
    let b = theme::VIOLET;
    let lerp = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        230,
    )
}

/// Paints a clickable entry/exit pin. Returns true when clicked.
/// Deliberately paints only the marker halo and concentric circle rings: no
/// pin glyph or connector/stem line is drawn between the icon slot and the
/// dot (the only line on the Connect map is the entry<->exit route arc).
fn paint_marker(ui: &Ui, painter: &Painter, center: Pos2, hop: Hop, ghost: bool) -> bool {
    let rect = Rect::from_center_size(center, vec2(30.0, 30.0));
    let response = ui.interact(
        rect,
        Id::new(("connect-marker", hop.lower())),
        Sense::click(),
    );
    let hovered = response.hovered();
    let scale = if hovered { 1.18 } else { 1.0 };
    let opacity = if ghost { 0.55 } else { 1.0 };
    let (fill, border, (r, g, b)) = match hop {
        Hop::Entry => (theme::ACCENT, theme::PIN_BORDER, (20u8, 231u8, 111u8)),
        Hop::Exit => (theme::VIOLET, theme::PIN_EXIT_BORDER, (167, 139, 250)),
    };
    let fill = fill.gamma_multiply(opacity);
    let border = border.gamma_multiply(opacity);

    if ghost {
        painter.circle_filled(
            center,
            (7.0 + 3.0) * scale,
            Color32::from_rgba_unmultiplied(255, 255, 255, (18.0 * opacity) as u8),
        );
    } else {
        // box-shadow: 0 0 0 5px rgba(color,.16), 0 0 20px rgba(color,.65)
        painter.circle_filled(
            center,
            20.0 * scale,
            Color32::from_rgba_unmultiplied(r, g, b, (22.0 * opacity) as u8),
        );
        painter.circle_filled(
            center,
            13.5 * scale,
            Color32::from_rgba_unmultiplied(r, g, b, (46.0 * opacity) as u8),
        );
        painter.circle_filled(
            center,
            12.0 * scale,
            Color32::from_rgba_unmultiplied(r, g, b, (41.0 * opacity) as u8),
        );
    }

    let outer = 7.0 * scale;
    let inner = outer - 2.5 * scale;
    painter.circle_filled(center, outer, border);
    painter.circle_filled(center, inner, fill);

    let mut response = response;
    if hovered {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
    }
    let title = format!(
        "Change {} gateway{}",
        hop.lower(),
        if ghost {
            " (last used gateway, automatic selection)"
        } else {
            ""
        }
    );
    response
        .on_hover_ui(|ui| {
            tooltips::tooltip_body(ui, None, &title);
        })
        .clicked()
}

fn paint_map_hint(painter: &Painter, rect: Rect, stage_bottom: f32) {
    let font = theme::font(theme::FONT_SM);
    let max_w = (rect.width() - 48.0).max(0.0);
    let text = widgets::truncate_text(painter, MAP_HINT, font.clone(), (max_w - 24.0).max(0.0));
    let text_w = widgets::text_width(painter, &text, font.clone());
    let width = (text_w + 24.0).min(max_w);
    let height = 24.0;
    let pill = Rect::from_min_size(
        pos2(rect.center().x - width * 0.5, stage_bottom - 4.0 - height),
        vec2(width, height),
    );
    painter.rect(
        pill,
        CornerRadius::same(theme::RADIUS_PILL),
        Color32::from_rgba_unmultiplied(11, 14, 18, 170),
        Stroke::new(1.0_f32, theme::LINE),
        StrokeKind::Inside,
    );
    painter.text(
        pill.center(),
        Align2::CENTER_CENTER,
        text,
        font,
        theme::TEXT_DIM,
    );
}

#[derive(Clone, Copy)]
struct RouteMeta {
    pinned: bool,
    class_badge: Option<NodeClass>,
    class_only: Option<ExitClass>,
}

/// Paints a route card (`route-side`) and returns true when clicked.
fn paint_route_side(
    ui: &Ui,
    painter: &Painter,
    rect: Rect,
    hop: Hop,
    display: &RouteDisplay,
    meta: RouteMeta,
    flags: Option<&FlagAtlas>,
) -> bool {
    let response = ui.interact(
        rect,
        Id::new(("connect-route", hop.lower())),
        Sense::click(),
    );
    let hovered = response.hovered();
    let (fill, border) = if hovered {
        (theme::SURFACE_2, theme::LINE_STRONG)
    } else {
        (theme::SURFACE, theme::LINE)
    };
    painter.rect(
        rect,
        CornerRadius::same(theme::RADIUS_SIDE),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let left = rect.left() + 14.0;
    let right = rect.right() - 14.0;
    let accent = match hop {
        Hop::Entry => theme::ACCENT,
        Hop::Exit => theme::VIOLET,
    };

    // Kicker row: hop dot + uppercase label + "Change ›".
    let kicker_y = rect.top() + 11.0 + 7.5;
    let dot_center = pos2(left + 3.0, kicker_y);
    painter.circle_filled(
        dot_center,
        6.0,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 46),
    );
    painter.circle_filled(dot_center, 3.0, accent);
    let kicker = hop.label().to_uppercase();
    painter.text(
        pos2(left + 6.0 + 7.0, kicker_y),
        Align2::LEFT_CENTER,
        kicker,
        theme::font(11.0),
        theme::TEXT_DIM,
    );
    let edit_color = if hovered {
        theme::TEXT
    } else {
        theme::TEXT_DIM
    };
    let chev_left = right - 12.0;
    painter.text(
        pos2(chev_left - 1.0, kicker_y),
        Align2::RIGHT_CENTER,
        "Change",
        theme::font(11.0),
        edit_color,
    );
    paint_icon(
        painter,
        pos2(right - 6.0, kicker_y),
        12.0,
        Icon::ChevronRight,
        edit_color,
        1.8 * 12.0 / 24.0,
    );

    // Main row: flag/globe + truncated title.
    let main_y = rect.top() + 11.0 + 15.0 + 3.0 + 10.5;
    let icon_left = left;
    let (icon_w, text_left) = match display.code.as_deref() {
        Some(code) => {
            let flag_rect =
                Rect::from_min_size(pos2(icon_left, main_y - 17.0 * 0.5), vec2(24.0, 17.0));
            let painted = flags.is_some_and(|f| f.paint(painter, flag_rect, code));
            if painted {
                painter.rect_stroke(
                    flag_rect,
                    CornerRadius::same(theme::RADIUS_FLAG),
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 31)),
                    StrokeKind::Inside,
                );
            } else {
                // Unknown code fallback: `.badge.unknown.route-flag` with `?`.
                let (bg, fg) = BadgeTone::Unknown.colors();
                painter.rect_filled(flag_rect, CornerRadius::same(theme::RADIUS_FLAG), bg);
                painter.text(
                    flag_rect.center(),
                    Align2::CENTER_CENTER,
                    "?",
                    theme::font(11.0),
                    fg,
                );
            }
            (24.0, icon_left + 24.0 + 9.0)
        }
        None => {
            paint_icon(
                painter,
                pos2(icon_left + 10.0, main_y),
                20.0,
                Icon::Globe,
                theme::TEXT_2,
                1.8 * 20.0 / 24.0,
            );
            (20.0, icon_left + 20.0 + 9.0)
        }
    };
    let _ = icon_w;
    let title_max = (right - text_left).max(0.0);
    let title = widgets::truncate_text(
        painter,
        &display.title,
        theme::font(theme::FONT_ROUTE_MAIN),
        title_max,
    );
    painter.text(
        pos2(text_left, main_y),
        Align2::LEFT_CENTER,
        title,
        theme::font(theme::FONT_ROUTE_MAIN),
        theme::TEXT,
    );

    // Meta row: detail + pinned / class badges.
    let meta_y = rect.top() + 11.0 + 15.0 + 3.0 + 21.0 + 3.0 + 10.5;
    let mut badges_list: Vec<(&str, BadgeTone)> = Vec::new();
    if let Some(class) = meta.class_badge {
        badges_list.push(class_badge(class));
    }
    if meta.pinned {
        badges_list.push(("Pinned", BadgeTone::Neutral));
    }
    if let Some(class_only) = meta.class_only {
        match class_only {
            ExitClass::Residential => {
                badges_list.push(("Residential only", BadgeTone::Residential));
            }
            ExitClass::Datacenter => {
                badges_list.push(("Datacenter only", BadgeTone::Datacenter));
            }
            ExitClass::Any => {}
        }
    }
    let badge_font = 10.5;
    let badge_pad = 6.0;
    let badge_gap = 6.0;
    let badge_heights = 19.0;
    let badges_w: f32 = badges_list
        .iter()
        .map(|(text, _)| badges::badge_width(painter, text, badge_font, badge_pad))
        .sum::<f32>()
        + badge_gap * badges_list.len().saturating_sub(1) as f32;
    let detail_max = (right
        - left
        - badges_w
        - if badges_list.is_empty() {
            0.0
        } else {
            badge_gap
        })
    .max(0.0);
    let detail_font = theme::font(theme::FONT_SM);
    let detail_shown =
        widgets::truncate_text(painter, &display.detail, detail_font.clone(), detail_max);
    let detail_w = if detail_shown.is_empty() {
        0.0
    } else {
        widgets::text_width(painter, &detail_shown, detail_font.clone())
    };
    if !detail_shown.is_empty() {
        painter.text(
            pos2(left, meta_y),
            Align2::LEFT_CENTER,
            detail_shown,
            detail_font,
            theme::TEXT_DIM,
        );
    }
    let mut bx = left
        + detail_w
        + if detail_w > 0.0 && !badges_list.is_empty() {
            badge_gap
        } else {
            0.0
        };
    for (text, tone) in badges_list {
        let w = badges::badge_width(painter, text, badge_font, badge_pad);
        badges::paint_badge(
            painter,
            pos2(bx, meta_y - badge_heights * 0.5),
            text,
            tone,
            badge_heights,
            badge_font,
            badge_pad,
        );
        bx += w + badge_gap;
    }

    if hovered {
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        response.clicked()
    } else {
        response.clicked()
    }
}

fn class_badge(class: NodeClass) -> (&'static str, BadgeTone) {
    match class {
        NodeClass::Residential => ("Residential", BadgeTone::Residential),
        NodeClass::Datacenter => ("Datacenter", BadgeTone::Datacenter),
        NodeClass::Unknown => ("Unknown", BadgeTone::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use eframe::egui::{Event, Modifiers, MouseWheelUnit, PointerButton, RawInput, Vec2, vec2};
    use nym_vpn_lib_types::{ExitPoint, VpnServiceConfig};

    fn key_event(key: egui::Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        }
    }

    fn run_connect_frame(
        ctx: &egui::Context,
        app: &mut NymLiteApp,
        screen: Rect,
        events: Vec<Event>,
        now: f64,
    ) {
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| show(app, ctx, now));
    }

    #[test]
    fn connect_map_surface_is_click_only() {
        let sense = connect_map_sense();
        assert!(sense.senses_click(), "country focus still uses map clicks");
        assert!(
            !sense.senses_drag(),
            "Connect map must not request drag gestures"
        );
    }

    #[test]
    fn route_dashes_clear_marker_halos_but_render_between_markers() {
        let map_rect = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 668.0));
        let from = pos2(250.0, 240.0);
        let to = pos2(780.0, 310.0);

        for &now in &[0.0, 0.17, 0.55, 1.1, 2.73] {
            let dashes = route_dash_segments(from, to, map_rect, false, now);
            assert!(
                dashes.len() >= 20,
                "entry<->exit route arc must still render (got {})",
                dashes.len()
            );
            for &(a, b, t) in &dashes {
                assert!(
                    (0.0..=1.0).contains(&t),
                    "gradient parameter must stay on the arc"
                );
                for p in [a, b] {
                    assert!(
                        p.distance(from) >= ROUTE_MARKER_CLEARANCE * 0.9,
                        "dash point {p:?} too close to the start marker ({:.2}px)",
                        p.distance(from)
                    );
                    assert!(
                        p.distance(to) >= ROUTE_MARKER_CLEARANCE * 0.9,
                        "dash point {p:?} too close to the end marker ({:.2}px)",
                        p.distance(to)
                    );
                }
            }
        }

        // Live dash animation keeps the same clearance as the phase advances.
        for &now in &[0.0, 0.4, 0.9, 1.6] {
            for (a, b, _) in route_dash_segments(from, to, map_rect, true, now) {
                for p in [a, b] {
                    assert!(p.distance(from) >= ROUTE_MARKER_CLEARANCE * 0.9);
                    assert!(p.distance(to) >= ROUTE_MARKER_CLEARANCE * 0.9);
                }
            }
        }

        // Overlapping markers have no visible arc span between their halos.
        let small_map = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        let close = route_dash_segments(pos2(50.0, 50.0), pos2(52.0, 50.0), small_map, false, 0.0);
        assert!(
            close.is_empty(),
            "markers inside the clearance should not draw a stray dot/dash"
        );
    }

    #[test]
    fn connect_map_ignores_pan_zoom_keys_wheel_drag_and_double_click() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let mut config = VpnServiceConfig::default();
        config.entry_point = EntryPoint::Random;
        config.exit_point = ExitPoint::Random;
        let (mut app, _commands, _events) = test_app(config);
        app.connect_route_key = Some((None, None));
        app.connect_view = Some(MapView::full());

        run_connect_frame(&ctx, &mut app, screen, Vec::new(), 1.0);
        let expected = Some(MapView::full());
        assert_eq!(app.connect_view, expected);
        assert!(app.anim.is_none());

        // Wheel zoom + all legacy keyboard shortcuts while hovering the map.
        let map_pos = pos2(640.0, 250.0);
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![
                Event::PointerMoved(map_pos),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, 120.0),
                    modifiers: Modifiers::default(),
                },
                key_event(egui::Key::Plus),
                key_event(egui::Key::Minus),
                key_event(egui::Key::Num0),
                key_event(egui::Key::ArrowLeft),
                key_event(egui::Key::ArrowRight),
                key_event(egui::Key::ArrowUp),
                key_event(egui::Key::ArrowDown),
            ],
            1.016,
        );
        assert_eq!(
            app.connect_view, expected,
            "wheel/keys must not zoom or pan the Connect map"
        );
        assert!(app.anim.is_none());

        // Primary-button drag across the map.
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![
                Event::PointerMoved(map_pos),
                Event::PointerButton {
                    pos: map_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::default(),
                },
            ],
            1.03,
        );
        let drag_to = pos2(760.0, 300.0);
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![Event::PointerMoved(drag_to)],
            1.05,
        );
        run_connect_frame(
            &ctx,
            &mut app,
            screen,
            vec![Event::PointerButton {
                pos: drag_to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }],
            1.06,
        );
        assert_eq!(
            app.connect_view, expected,
            "drag must not pan the Connect map"
        );
        assert!(app.anim.is_none());

        // Double-click zoom attempt.
        for step in 0..2 {
            let pos = pos2(620.0, 250.0);
            let press_at = 1.2 + step as f64 * 0.05;
            run_connect_frame(
                &ctx,
                &mut app,
                screen,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::default(),
                    },
                ],
                press_at,
            );
            run_connect_frame(
                &ctx,
                &mut app,
                screen,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::default(),
                }],
                press_at + 0.01,
            );
        }
        assert_eq!(
            app.connect_view, expected,
            "double-click must not zoom the Connect map"
        );
        assert!(app.anim.is_none());
    }
}
