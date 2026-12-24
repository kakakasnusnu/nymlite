//! Vector icons ported from `nym-vpn-app/src/components/Icons.tsx`.
//!
//! The legacy icons are 24x24 stroke SVGs (`stroke=currentColor`,
//! `stroke-width=1.8`, round caps/joins). They are repainted here directly
//! with egui shapes so the shell stays a single binary with no icon fonts or
//! image decoding at startup.

use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2,
};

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
    Bolt,
    Layers,
    Home,
    Server,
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
    // Legacy Plus/Minus use strokeWidth 2.2 (vs 1.8 base) in Icons.tsx.
    let stroke_width = if matches!(icon, Icon::Plus | Icon::Minus) {
        stroke_width * 2.2 / 1.8
    } else {
        stroke_width
    };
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
            // Legacy: M6.4 6.9 a8 8 0 1 0 11.2 0 — r8 arc from (6.4, 6.9) the
            // long way around the bottom to (17.6, 6.9).
            let start = (-5.1f32).atan2(-5.6);
            let sweep = 264.6f32.to_radians();
            let arc: Vec<(f32, f32)> = (0..=32)
                .map(|i| {
                    let a = start - sweep * (i as f32 / 32.0);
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
            // Legacy RefreshIcon: two r9 arcs (left -> top-right ending
            // ~(18.7, 5.7); right -> bottom-left ending ~(5.3, 18.3), then a
            // short tail to (3, 16)) with corner arrowheads
            // (21,3)-(21,8)-(16,8) and (8,16)-(3,16)-(3,21).
            let arc = |from_deg: f32, to_deg: f32, steps: usize| {
                let pts: Vec<Pos2> = (0..=steps)
                    .map(|i| {
                        let a =
                            (from_deg + (to_deg - from_deg) * i as f32 / steps as f32).to_radians();
                        pt(12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin())
                    })
                    .collect();
                painter.add(Shape::line(pts, round));
            };
            arc(180.0, 317.0, 28);
            polyline(&[(21.0, 3.0), (21.0, 8.0), (16.0, 8.0)], false);
            arc(0.0, 137.0, 28);
            polyline(&[(5.3, 18.3), (3.0, 16.0)], false);
            polyline(&[(8.0, 16.0), (3.0, 16.0), (3.0, 21.0)], false);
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
            // Legacy meridian is a pointed (leaf) ellipse, not a round one:
            // M12 3c2.5 2.6 3.8 5.7 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.7-3.8-9S9.5 5.6 12 3Z
            // Sampled as cubics and drawn as an open line (first == last):
            // a closed_line join on this eccentric curve tessellates into a
            // long vertical spike at small sizes with wide strokes.
            let cubic = |p0: (f32, f32), c1: (f32, f32), c2: (f32, f32), p1: (f32, f32)| {
                (1..=8).map(move |i| {
                    let t = i as f32 / 8.0;
                    let mt = 1.0 - t;
                    let a = mt * mt * mt;
                    let b = 3.0 * mt * mt * t;
                    let c = 3.0 * mt * t * t;
                    let d = t * t * t;
                    (
                        a * p0.0 + b * c1.0 + c * c2.0 + d * p1.0,
                        a * p0.1 + b * c1.1 + c * c2.1 + d * p1.1,
                    )
                })
            };
            let mut meridian: Vec<(f32, f32)> = vec![(12.0, 3.0)];
            // Right half: (12,3) -> (15.8,12) -> (12,21).
            meridian.extend(cubic((12.0, 3.0), (14.5, 5.6), (15.8, 8.7), (15.8, 12.0)));
            meridian.extend(cubic(
                (15.8, 12.0),
                (15.8, 15.3),
                (14.5, 18.4),
                (12.0, 21.0),
            ));
            // Left half (mirrored): (12,21) -> (8.2,12) -> (12,3).
            meridian.extend(cubic((12.0, 21.0), (9.5, 18.4), (8.2, 15.3), (8.2, 12.0)));
            meridian.extend(cubic((8.2, 12.0), (8.2, 8.7), (9.5, 5.6), (12.0, 3.0)));
            let pts: Vec<Pos2> = meridian.iter().map(|&(x, y)| pt(x, y)).collect();
            painter.add(Shape::line(pts, round));
        }
        Icon::Gear => {
            // Legacy GearIcon (lucide settings): centre hole r3 inside a
            // toothed ring. Sampled polar profile: 8 teeth with flat lands
            // at r8.6 separated by valleys at r6.9 (the previous alternating
            // every-30° polygon rendered as a sunburst star instead).
            painter.circle_stroke(pt(12.0, 12.0), 3.0 * scale, round);
            let teeth: Vec<(f32, f32)> = (0..=240)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / 240.0;
                    let phase = (a.to_degrees() + 22.5).rem_euclid(45.0);
                    let r = if phase < 12.0 || phase > 33.0 {
                        6.9
                    } else if phase < 17.0 {
                        6.9 + (phase - 12.0) / 5.0 * 1.7
                    } else if phase <= 28.0 {
                        8.6
                    } else {
                        8.6 - (phase - 28.0) / 5.0 * 1.7
                    };
                    (12.0 + r * a.cos(), 12.0 + r * a.sin())
                })
                .collect();
            let pts: Vec<Pos2> = teeth.iter().map(|&(x, y)| pt(x, y)).collect();
            // Open line (samples already wrap to the start point): a
            // closed_line join tessellates into a vertical spike here.
            painter.add(Shape::line(pts, round));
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
            painter.circle_stroke(pt(12.0, 12.0), 9.0 * scale, round);
            polyline(&[(12.0, 7.5), (12.0, 12.0), (15.0, 14.0)], false);
        }
        Icon::Bolt => {
            polyline(
                &[
                    (13.0, 2.0),
                    (4.5, 13.5),
                    (11.0, 13.5),
                    (10.0, 22.0),
                    (18.5, 10.5),
                    (12.0, 10.5),
                    (13.0, 2.0),
                ],
                false,
            );
        }
        Icon::Layers => {
            polyline(
                &[
                    (12.0, 3.0),
                    (21.0, 8.0),
                    (12.0, 13.0),
                    (3.0, 8.0),
                    (12.0, 3.0),
                ],
                false,
            );
            polyline(&[(3.0, 13.0), (12.0, 18.0), (21.0, 13.0)], false);
        }
        Icon::Home => {
            polyline(&[(3.5, 10.5), (12.0, 3.5), (20.5, 10.5)], false);
            polyline(&[(5.5, 9.5), (5.5, 20.0), (18.5, 20.0), (18.5, 9.5)], false);
            polyline(
                &[(10.0, 20.0), (10.0, 14.5), (14.0, 14.5), (14.0, 20.0)],
                false,
            );
        }
        Icon::Server => {
            let rect1 = Rect::from_min_size(pt(3.5, 4.0), vec2(17.0 * scale, 6.5 * scale));
            let rect2 = Rect::from_min_size(pt(3.5, 13.5), vec2(17.0 * scale, 6.5 * scale));
            painter.rect_stroke(
                rect1,
                CornerRadius::same((1.6 * scale).round() as u8),
                round,
                StrokeKind::Inside,
            );
            painter.rect_stroke(
                rect2,
                CornerRadius::same((1.6 * scale).round() as u8),
                round,
                StrokeKind::Inside,
            );
            painter.circle_filled(pt(7.0, 7.25), (0.5 * scale).max(0.6), color);
            painter.circle_filled(pt(7.0, 16.75), (0.5 * scale).max(0.6), color);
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
