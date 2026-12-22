//! Vector icons ported from `nym-vpn-app/src/components/Icons.tsx`.
//!
//! The legacy icons are 24x24 stroke SVGs (`stroke=currentColor`,
//! `stroke-width=1.8`, round caps/joins). They are repainted here directly
//! with egui shapes so the shell stays a single binary with no icon fonts or
//! image decoding at startup.

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Power,
    Map,
    List,
    Plus,
    Minus,
    Fit,
    Refresh,
    Shield,
    Globe,
    Gear,
    Search,
    ChevronRight,
    ChevronLeft,
    Check,
    Info,
    Alert,
    Pin,
    Target,
    Clock,
    Spinner,
}

/// Paints a 24-grid icon centered inside `rect`, using `size` as the icon box.
pub fn paint_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    icon: Icon,
    color: Color32,
    stroke_width: f32,
) {
    let scale = size / 24.0;
    let origin = center - vec2(size * 0.5, size * 0.5);
    let pt = |x: f32, y: f32| -> Pos2 { origin + vec2(x * scale, y * scale) };
    let stroke = Stroke::new(stroke_width, color);
    let round = Stroke {
        width: stroke_width,
        color,
    };

    let polyline = |points: &[(f32, f32)], closed: bool| {
        let mut pts: Vec<Pos2> = points.iter().map(|&(x, y)| pt(x, y)).collect();
        if closed {
            painter.add(Shape::closed_line(std::mem::take(&mut pts), round));
        } else if pts.len() >= 2 {
            painter.add(Shape::line(pts, round));
        }
    };

    match icon {
        Icon::Power => {
            polyline(&[(12.0, 3.0), (12.0, 12.0)], false);
            let arc: Vec<(f32, f32)> = (0..=28)
                .map(|i| {
                    let deg = -50.0 + 280.0 * (i as f32 / 28.0);
                    let a = deg.to_radians();
                    (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = arc.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::line(pts, round));
        }
        Icon::Map => {
            polyline(
                &[
                    (3.0, 6.0),
                    (9.0, 4.0),
                    (15.0, 6.0),
                    (21.0, 4.0),
                    (21.0, 18.0),
                    (15.0, 20.0),
                    (9.0, 18.0),
                    (3.0, 20.0),
                ],
                true,
            );
            polyline(&[(9.0, 4.0), (9.0, 18.0)], false);
            polyline(&[(15.0, 6.0), (15.0, 20.0)], false);
        }
        Icon::List => {
            polyline(&[(8.5, 6.5), (21.0, 6.5)], false);
            polyline(&[(8.5, 12.0), (21.0, 12.0)], false);
            polyline(&[(8.5, 17.5), (21.0, 17.5)], false);
            for y in [6.5, 12.0, 17.5] {
                painter.circle_filled(pt(4.0, y), (0.9 * scale).max(1.0), color);
            }
        }
        Icon::Plus => {
            polyline(&[(12.0, 5.0), (12.0, 19.0)], false);
            polyline(&[(5.0, 12.0), (19.0, 12.0)], false);
        }
        Icon::Minus => polyline(&[(5.0, 12.0), (19.0, 12.0)], false),
        Icon::Fit => {
            polyline(&[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)], false);
            polyline(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)], false);
            polyline(&[(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)], false);
            polyline(&[(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)], false);
        }
        Icon::Refresh => {
            polyline(&[(3.0, 12.0), (3.0, 8.0), (7.0, 8.0)], false);
            let arc1: Vec<(f32, f32)> = (0..=20)
                .map(|i| {
                    let a = (200.0 + 150.0 * (i as f32 / 20.0)).to_radians();
                    (12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = arc1.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::line(pts, round));
            polyline(&[(21.0, 12.0), (21.0, 16.0), (17.0, 16.0)], false);
            let arc2: Vec<(f32, f32)> = (0..=20)
                .map(|i| {
                    let a = (20.0 + 150.0 * (i as f32 / 20.0)).to_radians();
                    (12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = arc2.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::line(pts, round));
        }
        Icon::Shield => {
            polyline(
                &[
                    (12.0, 3.0),
                    (4.5, 6.0),
                    (4.5, 11.2),
                    (12.0, 21.0),
                    (19.5, 11.2),
                    (19.5, 6.0),
                ],
                true,
            );
        }
        Icon::Globe => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, round);
            polyline(&[(3.0, 12.0), (21.0, 12.0)], false);
            let meridian: Vec<(f32, f32)> = (0..=32)
                .map(|i| {
                    let t = std::f32::consts::TAU * i as f32 / 32.0;
                    (12.0 + 3.8 * t.cos(), 12.0 + 9.0 * t.sin())
                })
                .collect();
            let pts: Vec<Pos2> = meridian.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::closed_line(pts, round));
        }
        Icon::Gear => {
            painter.circle_stroke(pt(12.0, 12.0), 3.0 * scale, round);
            let teeth: Vec<(f32, f32)> = (0..=48)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / 48.0;
                    let r = if i % 6 == 0 { 8.6 } else { 6.6 };
                    (12.0 + r * a.cos(), 12.0 + r * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = teeth.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::closed_line(pts, round));
        }
        Icon::Search => {
            painter.circle_stroke(pt(11.0, 11.0), 6.5 * scale, round);
            polyline(&[(20.0, 20.0), (16.4, 16.4)], false);
        }
        Icon::ChevronRight => polyline(&[(9.0, 5.0), (16.0, 12.0), (9.0, 19.0)], false),
        Icon::ChevronLeft => polyline(&[(15.0, 5.0), (8.0, 12.0), (15.0, 19.0)], false),
        Icon::Check => polyline(&[(4.5, 12.5), (9.5, 17.5), (19.5, 6.5)], false),
        Icon::Info => {
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, round);
            polyline(&[(12.0, 11.0), (12.0, 16.0)], false);
            painter.circle_filled(pt(12.0, 7.8), (1.0 * scale).max(1.0), color);
        }
        Icon::Alert => {
            polyline(&[(12.0, 4.0), (3.0, 19.5), (21.0, 19.5)], true);
            polyline(&[(12.0, 10.0), (12.0, 14.2)], false);
            painter.circle_filled(pt(12.0, 17.0), (1.0 * scale).max(1.0), color);
        }
        Icon::Pin => {
            polyline(
                &[
                    (9.0, 3.0),
                    (15.0, 3.0),
                    (14.0, 8.5),
                    (17.2, 11.2),
                    (17.2, 13.0),
                    (6.8, 13.0),
                    (6.8, 11.2),
                    (10.0, 8.5),
                ],
                true,
            );
            polyline(&[(12.0, 13.0), (12.0, 21.0)], false);
        }
        Icon::Target => {
            painter.circle_stroke(pt(12.0, 12.0), 7.5 * scale, round);
            painter.circle_filled(pt(12.0, 12.0), 2.6 * scale, color);
        }
        Icon::Clock => {
            painter.circle_stroke(pt(12.0, 12.0), 8.5 * scale, round);
            polyline(&[(12.0, 7.0), (12.0, 12.0), (15.5, 14.2)], false);
        }
        Icon::Spinner => {
            let pts: Vec<(f32, f32)> = (0..=24)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * 0.72 * (i as f32 / 24.0);
                    (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::line(pts, round));
        }
    }
    let _ = stroke;
}

/// Convenience for places that just need an icon box allocated in a layout.
pub fn icon(
    ui: &mut eframe::egui::Ui,
    icon: Icon,
    size: f32,
    color: Color32,
) -> eframe::egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), eframe::egui::Sense::hover());
    paint_icon(
        ui.painter(),
        rect.center(),
        size,
        icon,
        color,
        1.8 * size / 24.0,
    );
    response
}

/// Small helper used by tests: all icon coordinates stay inside the 24x24 box.
pub fn icon_box() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(24.0, 24.0))
}
