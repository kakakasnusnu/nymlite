//! Web Mercator map geometry, viewport math and country hit-testing.
//!
//! The numbers match `nym-vpn-app/src/lib/map.ts` and the generated Natural
//! Earth paths: full map is 1000 units wide, cropped to 84°N .. 58°S, which
//! gives an aspect ratio of about 1.4968.

use std::sync::LazyLock;

use eframe::egui::{Pos2, Rect, Vec2, pos2};

use crate::assets::COUNTRIES;

pub const MAP_WIDTH: f32 = 1000.0;
pub const MAP_LAT_TOP: f32 = 84.0;
pub const MAP_LAT_BOTTOM: f32 = -58.0;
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

/// Graticule latitudes drawn by the map painters (`app.rs` paint_grid and
/// `locations.rs` paint_locations_world). The equator (lat 0) is skipped: it
/// reads as a seam across the map and the country outlines already carry the
/// same information.
pub fn graticule_lats() -> &'static [f32] {
    const LATS: &[f32] = &[-30.0, 30.0, 60.0];
    LATS
}

/// Graticule longitudes drawn by the map painters. The prime meridian (lon 0)
/// is skipped: `lon_to_x(0)` is the exact horizontal centre of the default
/// full-map view, where a straight line reads as a seam.
pub fn graticule_lons() -> impl Iterator<Item = i32> {
    (-150..=150).step_by(30).filter(|lon| *lon != 0)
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
            x: self.x.clamp(0.0, MAP_WIDTH - width),
            y: self.y.clamp(0.0, map_height() - height),
            width,
            height,
        }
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
/// (`MIN_VIEW_WIDTH = 360`) with 180/130 map units of padding.
pub fn view_for_points(points: &[Pos2]) -> MapView {
    if points.is_empty() {
        return MapView::full();
    }
    const MIN_VIEW_WIDTH: f32 = 360.0;
    const PAD_X: f32 = 180.0;
    const PAD_Y: f32 = 130.0;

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
        x: (cx - width * 0.5).clamp(0.0, MAP_WIDTH - width),
        y: (cy - height * 0.5).clamp(0.0, map_height() - height),
        width,
        height,
    }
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
        assert!((map_height() - 668.1).abs() < 0.5);
        assert!((map_aspect() - 1.4968).abs() < 0.01);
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
        assert!(view.x >= 0.0);
        assert!(view.y + view.height <= map_height() + 1e-3);
    }

    #[test]
    fn graticule_lines_skip_the_map_centre() {
        assert!(!graticule_lats().contains(&0.0));
        assert!(graticule_lats().contains(&-30.0));
        assert!(graticule_lats().contains(&30.0));
        assert!(graticule_lats().contains(&60.0));
        let lons: Vec<i32> = graticule_lons().collect();
        assert!(!lons.contains(&0));
        assert_eq!(lons.first().copied(), Some(-150));
        assert_eq!(lons.last().copied(), Some(150));
        assert_eq!(lons.len(), 10);
        // The prime meridian sits exactly at the horizontal centre of the
        // full map (within float precision), which is why it is excluded
        // from the graticule.
        assert!((lon_to_x(0.0) - MAP_WIDTH * 0.5).abs() < 1e-3);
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
