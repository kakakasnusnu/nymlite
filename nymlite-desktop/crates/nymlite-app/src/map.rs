//! Web Mercator map geometry, viewport math and country hit-testing.
//!
//! The numbers match `nym-vpn-app/src/lib/map.ts` and the generated Natural
//! Earth paths: full map is 1000 units wide, cropped to 84°N .. 58°S, which
//! gives an aspect ratio of about 1.4968.

use std::sync::LazyLock;

use eframe::egui::{Pos2, Rect, Vec2, pos2};

use crate::assets::COUNTRIES;

pub const MAP_WIDTH: f32 = 1000.0;
/// Minimum Connect framing width (≈2.8× zoom-out limit from `viewForPoints`).
pub const MIN_VIEW_WIDTH: f32 = 360.0;
pub const MAP_LAT_TOP: f32 = 84.0;
pub const MAP_LAT_BOTTOM: f32 = -72.0;
/// Deepest interactive zoom (10× relative to the full world).
pub const MIN_ZOOM_WIDTH: f32 = 100.0;

const DEG_TO_RAD: f32 = std::f32::consts::PI / 180.0;
const PX_PER_LON_DEGREE: f32 = MAP_WIDTH / 360.0;
const MAX_MERCATOR_LAT: f32 = 85.051_128_78;

fn mercator_deg(lat: f32) -> f32 {
    let clamped = lat.clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT);
    (std::f32::consts::FRAC_PI_4 + clamped * DEG_TO_RAD * 0.5)
        .tan()
        .ln()
        / DEG_TO_RAD
}

static MERCATOR_TOP: LazyLock<f32> = LazyLock::new(|| mercator_deg(MAP_LAT_TOP));
static MERCATOR_BOTTOM: LazyLock<f32> = LazyLock::new(|| mercator_deg(MAP_LAT_BOTTOM));
static MAP_HEIGHT: LazyLock<f32> =
    LazyLock::new(|| (*MERCATOR_TOP - *MERCATOR_BOTTOM) * PX_PER_LON_DEGREE);
static MAP_ASPECT: LazyLock<f32> = LazyLock::new(|| MAP_WIDTH / *MAP_HEIGHT);

pub fn map_height() -> f32 {
    *MAP_HEIGHT
}

pub fn map_aspect() -> f32 {
    *MAP_ASPECT
}

pub fn lon_to_x(lon: f32) -> f32 {
    (lon.clamp(-180.0, 180.0) + 180.0) * PX_PER_LON_DEGREE
}

pub fn lat_to_y(lat: f32) -> f32 {
    (*MERCATOR_TOP - mercator_deg(lat.clamp(MAP_LAT_BOTTOM, MAP_LAT_TOP))) * PX_PER_LON_DEGREE
}

pub fn project(lat: f32, lon: f32) -> Pos2 {
    pos2(lon_to_x(lon), lat_to_y(lat))
}

/// Consecutive point pairs of a ring (including the closing pair), skipping
/// artificial dateline edges: segments lying on the lon ±180 cut (both
/// endpoints at x=0 / x=MAP_WIDTH) and segments jumping >400 map units in x
/// (ring-closing dateline jump). Shared by the Connect and Locations
/// outline painters so neither draws a spurious seam line.
pub fn ring_visible_segments(ring: &[Pos2]) -> Vec<(Pos2, Pos2)> {
    if ring.len() < 2 {
        return Vec::new();
    }
    let on_cut = |x: f32| x <= 0.01 || x >= MAP_WIDTH - 0.01;
    (0..ring.len())
        .map(|i| (ring[i], ring[(i + 1) % ring.len()]))
        .filter(|(a, b)| !(on_cut(a.x) && on_cut(b.x)) && (b.x - a.x).abs() <= 400.0)
        .collect()
}

fn mercator_inv_deg(merc: f32) -> f32 {
    let rad = merc * DEG_TO_RAD;
    (2.0 * rad.exp().atan() - std::f32::consts::FRAC_PI_2) / DEG_TO_RAD
}

/// Latitude whose Mercator y is `y` map units from the top.
pub fn y_to_lat(y: f32) -> f32 {
    mercator_inv_deg(*MERCATOR_TOP - y / PX_PER_LON_DEGREE)
}

/// Graticule latitudes: evenly spaced in screen (Mercator) space — the map
/// height divided into 6 equal bands, lines at each interior boundary. This
/// deliberately includes the equator and avoids the legacy double-height
/// gap at the centre caused by skipping lat 0.
pub fn graticule_lats() -> Vec<f32> {
    let h = map_height();
    (1..6).map(|i| y_to_lat(h * i as f32 / 6.0)).collect()
}

/// Graticule longitudes drawn by the map painters: every 30°, including the
/// prime meridian, so gaps are uniform (no double-width centre gap).
pub fn graticule_lons() -> impl Iterator<Item = i32> {
    (-150..=150).step_by(30)
}

/// Normalize a map x into `[0, MAP_WIDTH)` for the wrap-around world.
pub fn wrap_x(x: f32) -> f32 {
    x.rem_euclid(MAP_WIDTH)
}

/// Crop of the full map that is currently visible, in map units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapView {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl MapView {
    pub fn full() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: MAP_WIDTH,
            height: map_height(),
        }
    }

    pub fn clamp(self) -> Self {
        let width = self.width.clamp(MIN_ZOOM_WIDTH, MAP_WIDTH);
        let height = width / map_aspect();
        Self {
            // Horizontal wraps around the dateline: x is normalized into
            // [0, MAP_WIDTH) and the viewport may extend past MAP_WIDTH,
            // where painters draw the world again at +MAP_WIDTH.
            x: if width >= MAP_WIDTH {
                0.0
            } else {
                wrap_x(self.x)
            },
            y: self.y.clamp(0.0, (map_height() - height).max(0.0)),
            width,
            height,
        }
    }

    /// World x-offsets (in map units) to paint for this view: `0` always,
    /// plus `+MAP_WIDTH` when the viewport wraps past the right edge.
    pub fn wrap_offsets(self) -> Vec<f32> {
        let v = self.clamp();
        let mut offsets = vec![0.0];
        if v.x + v.width > MAP_WIDTH + 1e-3 {
            offsets.push(MAP_WIDTH);
        }
        offsets
    }

    pub fn zoom_factor(self) -> f32 {
        MAP_WIDTH / self.width
    }

    /// Zoom keeping the point at (`fx`, `fy`) of the viewport fixed.
    pub fn zoom_at(self, factor: f32, fx: f32, fy: f32) -> Self {
        let current = self.clamp();
        let width = (current.width / factor).clamp(MIN_ZOOM_WIDTH, MAP_WIDTH);
        let height = width / map_aspect();
        let anchor_x = current.x + fx * current.width;
        let anchor_y = current.y + fy * current.height;
        Self {
            x: anchor_x - fx * width,
            y: anchor_y - fy * height,
            width,
            height,
        }
        .clamp()
    }

    pub fn pan_by(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
        .clamp()
    }

    pub fn fit(self, rect: Rect) -> MapFit {
        let view = self.clamp();
        let scale = if rect.width() > 0.0 && rect.height() > 0.0 {
            (rect.width() / view.width).min(rect.height() / view.height)
        } else {
            0.0
        };
        let content = Vec2::new(view.width * scale, view.height * scale);
        MapFit {
            scale,
            offset: (rect.size() - content) * 0.5,
            content,
        }
    }
}

/// How a viewport is letterboxed inside a rectangle (`xMidYMid meet`).
#[derive(Clone, Copy, Debug)]
pub struct MapFit {
    pub scale: f32,
    pub offset: Vec2,
    pub content: Vec2,
}

impl MapFit {
    pub fn to_screen(&self, p: Pos2, view: MapView, rect: Rect) -> Pos2 {
        rect.min + self.offset + Vec2::new((p.x - view.x) * self.scale, (p.y - view.y) * self.scale)
    }

    pub fn to_map(&self, screen: Pos2, view: MapView, rect: Rect) -> Pos2 {
        if self.scale <= 0.0 {
            return pos2(view.x + view.width * 0.5, view.y + view.height * 0.5);
        }
        let local = screen - rect.min - self.offset;
        pos2(view.x + local.x / self.scale, view.y + local.y / self.scale)
    }

    /// Viewport fraction (0..1) of a screen position, clamped to the content.
    pub fn fraction(&self, screen: Pos2, rect: Rect) -> (f32, f32) {
        if self.content.x <= 0.0 || self.content.y <= 0.0 {
            return (0.5, 0.5);
        }
        let local = screen - rect.min - self.offset;
        (
            (local.x / self.content.x).clamp(0.0, 1.0),
            (local.y / self.content.y).clamp(0.0, 1.0),
        )
    }
}

/// Build a cropped view that frames the given points (entry/exit markers).
/// Mirrors `viewForPoints` in the legacy `src/lib/map.ts`: max zoom ~2.8x
/// (`MIN_VIEW_WIDTH = 360`). Padding is deliberately wider than legacy's
/// 180/130 (280/190): the Connect stage is much wider than the dock card,
/// and tight framing left the stage's bottom corners as empty ocean.
/// Zooming out a little puts real coastline (Mexico, Sahara, …) along the
/// bottom edge; the remaining Pacific/Atlantic corners are softened by the
/// stage bottom fade in the Connect screen.
pub fn view_for_points(points: &[Pos2]) -> MapView {
    if points.is_empty() {
        return MapView::full();
    }
    const PAD_X: f32 = 280.0;
    const PAD_Y: f32 = 190.0;

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }

    let span_x = max_x - min_x;
    let span_y = max_y - min_y;
    let needed_width = MIN_VIEW_WIDTH
        .max(span_x + PAD_X)
        .max((span_y + PAD_Y) * map_aspect());
    let width = needed_width.min(MAP_WIDTH);
    let height = width / map_aspect();
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    MapView {
        // No right-edge clamp: callers may pass dateline-wrapped points
        // (exit copy past x=1000) whose midpoint sits past the edge.
        // `wrap_x` normalizes into [0, MAP_WIDTH) and painters draw the
        // +MAP_WIDTH offset copy when the viewport extends past the edge.
        x: if width >= MAP_WIDTH {
            0.0
        } else {
            wrap_x(cx - width * 0.5)
        },
        y: (cy - height * 0.5).clamp(0.0, map_height() - height),
        width,
        height,
    }
}

/// Shift `p.x` by ±MAP_WIDTH (choosing the copy nearest `anchor_x`) so
/// dateline-crossing pairs project next to each other instead of spanning
/// the whole world. Used by the Connect screen's route framing/projection.
pub fn wrap_point_near(p: Pos2, anchor_x: f32) -> Pos2 {
    let mut x = p.x;
    if x - anchor_x > MAP_WIDTH * 0.5 {
        x -= MAP_WIDTH;
    } else if anchor_x - x > MAP_WIDTH * 0.5 {
        x += MAP_WIDTH;
    }
    pos2(x, p.y)
}

/// A cropped view framing `bbox`, with a little breathing room.
pub fn view_for_bbox(bbox: Rect) -> MapView {
    let pad = bbox.size() * 0.35 + Vec2::splat(24.0);
    let needed = (bbox.size() + pad).max(Vec2::new(120.0, 120.0 / map_aspect()));
    let width = needed.x.max(needed.y * map_aspect()).min(MAP_WIDTH);
    let height = width / map_aspect();
    let center = bbox.center();
    MapView {
        x: (center.x - width * 0.5).clamp(0.0, MAP_WIDTH - width),
        y: (center.y - height * 0.5).clamp(0.0, map_height() - height),
        width,
        height,
    }
}

pub struct Country {
    pub code: &'static str,
    pub name: &'static str,
    pub rings: Vec<Vec<Pos2>>,
    /// Triangles indexing the flattened ring vertices of this country.
    pub tris: Vec<[u32; 3]>,
    pub bbox: Rect,
    pub vertex_count: u32,
}

impl Country {
    fn contains(&self, p: Pos2) -> bool {
        self.rings.iter().any(|ring| point_in_ring(p, ring))
    }
}

pub struct World {
    pub countries: Vec<Country>,
    pub vertex_count: usize,
    pub triangle_count: usize,
}

impl World {
    pub fn load() -> Self {
        let mut countries = Vec::with_capacity(COUNTRIES.len());
        let mut vertex_count = 0usize;
        let mut triangle_count = 0usize;

        for shape in COUNTRIES {
            let point_count = shape.points.len() / 2;
            let mut rings: Vec<Vec<Pos2>> = Vec::with_capacity(shape.ring_starts.len());
            let mut min = pos2(f32::INFINITY, f32::INFINITY);
            let mut max = pos2(f32::NEG_INFINITY, f32::NEG_INFINITY);

            for (i, &start) in shape.ring_starts.iter().enumerate() {
                let end = shape
                    .ring_starts
                    .get(i + 1)
                    .copied()
                    .unwrap_or(point_count as u32);
                let mut ring = Vec::with_capacity((end - start) as usize);
                for k in start..end {
                    let p = pos2(
                        shape.points[k as usize * 2],
                        shape.points[k as usize * 2 + 1],
                    );
                    min.x = min.x.min(p.x);
                    min.y = min.y.min(p.y);
                    max.x = max.x.max(p.x);
                    max.y = max.y.max(p.y);
                    ring.push(p);
                }
                rings.push(ring);
            }

            let mut tris = Vec::new();
            let mut base = 0u32;
            for ring in &rings {
                let mut flat = Vec::with_capacity(ring.len() * 2);
                for p in ring {
                    flat.push(p.x);
                    flat.push(p.y);
                }
                match earcutr::earcut(&flat, &[], 2) {
                    Ok(indices) if indices.len() >= 3 => {
                        for t in indices.chunks_exact(3) {
                            tris.push([base + t[0] as u32, base + t[1] as u32, base + t[2] as u32]);
                        }
                    }
                    _ => {
                        // Fan fallback; only used for degenerate rings.
                        for i in 1..ring.len().saturating_sub(1) {
                            tris.push([base, base + i as u32, base + i as u32 + 1]);
                        }
                    }
                }
                base += ring.len() as u32;
            }

            let vertex_count_country = base;
            vertex_count += vertex_count_country as usize;
            triangle_count += tris.len();

            countries.push(Country {
                code: shape.code,
                name: shape.name,
                rings,
                tris,
                bbox: Rect::from_min_max(min, max),
                vertex_count: vertex_count_country,
            });
        }

        Self {
            countries,
            vertex_count,
            triangle_count,
        }
    }

    pub fn country_at(&self, p: Pos2) -> Option<usize> {
        let p = pos2(wrap_x(p.x), p.y);
        self.countries
            .iter()
            .position(|c| c.bbox.contains(p) && c.contains(p))
    }

    pub fn index_of(&self, code: &str) -> Option<usize> {
        self.countries.iter().position(|c| c.code == code)
    }
}

fn point_in_ring(p: Pos2, ring: &[Pos2]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[j];
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_matches_reference_points() {
        assert!((lon_to_x(-180.0) - 0.0).abs() < 1e-3);
        assert!((lon_to_x(0.0) - 500.0).abs() < 1e-3);
        assert!((lon_to_x(180.0) - 1000.0).abs() < 1e-3);
        // Web Mercator y for the equator, in the cropped frame.
        assert!((lat_to_y(0.0) - 469.33).abs() < 0.5);
        assert!(map_height() > 668.1, "southern crop extended past 58°S");
        assert!(map_aspect() < 1.4968);
    }

    #[test]
    fn zoom_keeps_anchor_fixed() {
        let view = MapView::full().zoom_at(3.0, 0.25, 0.75);
        let fx = (view.x + view.width * 0.25) / MAP_WIDTH;
        let fy = (view.y + view.height * 0.75) / map_height();
        assert!((fx - 0.25).abs() < 1e-3);
        assert!((fy - 0.75).abs() < 1e-3);
    }

    #[test]
    fn clamp_stays_inside_world() {
        let view = MapView {
            x: -500.0,
            y: 9000.0,
            width: 10.0,
            height: 10.0,
        }
        .clamp();
        assert!(view.width >= MIN_ZOOM_WIDTH);
        assert!(view.x >= 0.0 && view.x < MAP_WIDTH);
        assert!(view.y + view.height <= map_height() + 1e-3);
    }

    #[test]
    fn clamp_wraps_around_the_dateline() {
        let view = MapView {
            x: MAP_WIDTH - 50.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        }
        .clamp();
        assert!((view.x - (MAP_WIDTH - 50.0)).abs() < 1e-3);
        assert!(view.x + view.width > MAP_WIDTH);
        assert_eq!(view.wrap_offsets(), vec![0.0, MAP_WIDTH]);
        // Panning left past 0 wraps to the other side.
        let wrapped = MapView {
            x: 10.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        }
        .pan_by(-60.0, 0.0);
        assert!((wrapped.x - (MAP_WIDTH - 50.0)).abs() < 1e-3);
        // Full-world view never wraps.
        assert_eq!(MapView::full().clamp().wrap_offsets(), vec![0.0]);
    }

    #[test]
    fn graticule_is_evenly_spaced_including_centre_lines() {
        let lats = graticule_lats();
        assert_eq!(lats.len(), 5);
        let ys: Vec<f32> = lats.iter().map(|lat| lat_to_y(*lat)).collect();
        let mut prev = 0.0;
        for y in &ys {
            assert!((y - prev - map_height() / 6.0).abs() < 1.0, "even gaps");
            prev = *y;
        }
        assert!((map_height() - prev - map_height() / 6.0).abs() < 1.0);
        let lons: Vec<i32> = graticule_lons().collect();
        assert!(lons.contains(&0), "prime meridian included");
        assert_eq!(lons.len(), 11);
        for w in lons.windows(2) {
            assert_eq!(w[1] - w[0], 30);
        }
    }

    #[test]
    fn view_for_points_frames_route() {
        assert_eq!(view_for_points(&[]), MapView::full());
        let single = view_for_points(&[project(48.85, 2.35)]);
        assert!((single.width - 360.0).abs() < 1e-3);

        let us = project(39.0, -98.0);
        let fr = project(48.85, 2.35);
        let both = view_for_points(&[us, fr]);
        assert!(both.width >= 360.0 && both.width <= MAP_WIDTH);
        assert!((both.width / both.height - map_aspect()).abs() < 1e-3);
        assert!(both.x >= 0.0 && both.x + both.width <= MAP_WIDTH + 1e-3);
        assert!(both.y >= 0.0 && both.y + both.height <= map_height() + 1e-3);
    }

    #[test]
    fn ring_segments_skip_dateline_cut_and_jump() {
        // Normal segment kept (incl. closing pair).
        let ring = vec![pos2(10.0, 10.0), pos2(20.0, 10.0), pos2(20.0, 20.0)];
        assert_eq!(ring_visible_segments(&ring).len(), 3);
        // Segment lying on the cut (x=0 to x=1000) skipped.
        let cut = vec![pos2(0.0, 10.0), pos2(MAP_WIDTH, 10.0), pos2(500.0, 20.0)];
        let segs = ring_visible_segments(&cut);
        assert!(
            segs.iter()
                .all(|(a, b)| !(a.x <= 0.01 && b.x >= MAP_WIDTH - 0.01)
                    && !(b.x <= 0.01 && a.x >= MAP_WIDTH - 0.01))
        );
        // Closing dateline jump (>400) skipped.
        let jump = vec![pos2(990.0, 10.0), pos2(5.0, 10.0), pos2(5.0, 30.0)];
        let segs = ring_visible_segments(&jump);
        assert!(segs.iter().all(|(a, b)| (b.x - a.x).abs() <= 400.0));
    }

    #[test]
    fn hit_test_known_countries() {
        let world = World::load();
        let cases = [
            (39.0, -98.0, "US"),
            (48.85, 2.35, "FR"),
            (-33.9, 151.2, "AU"),
            (35.7, 139.7, "JP"),
            (-1.3, 36.8, "KE"),
        ];
        for (lat, lon, code) in cases {
            let hit = world
                .country_at(project(lat, lon))
                .map(|i| world.countries[i].code);
            assert_eq!(hit, Some(code), "hit test for {code}");
        }
    }
}
