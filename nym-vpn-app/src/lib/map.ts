import type { Gateway } from '../types/tauri';

/**
 * Shared geometry for the world map backdrop (`public/world-map.svg`) and the
 * markers/dots placed over it. The SVG is generated in an equirectangular
 * projection, cropped to the inhabited latitudes (84°N .. 58°S).
 */
export const MAP_WIDTH = 1000;
export const MAP_LAT_TOP = 84;
export const MAP_LAT_BOTTOM = -58;
export const MAP_HEIGHT =
  ((MAP_LAT_TOP - MAP_LAT_BOTTOM) * MAP_WIDTH) / 360;
export const MAP_ASPECT = MAP_WIDTH / MAP_HEIGHT;

export type MapPoint = {
  /** percent from the left edge of the displayed map frame */
  left: number;
  /** percent from the top edge of the displayed map frame */
  top: number;
};

/** Position in full-map SVG units (0..1000 horizontally). */
export type MapPx = {
  x: number;
  y: number;
};

/** Crop of the full map shown by the `<svg viewBox>`. */
export type MapView = {
  x: number;
  y: number;
  width: number;
  height: number;
};

export const FULL_VIEW: MapView = {
  x: 0,
  y: 0,
  width: MAP_WIDTH,
  height: MAP_HEIGHT,
};

export function projectPx(lat: number, lon: number): MapPx {
  const clampedLat = Math.max(MAP_LAT_BOTTOM, Math.min(MAP_LAT_TOP, lat));
  const clampedLon = Math.max(-180, Math.min(180, lon));
  return {
    x: ((clampedLon + 180) / 360) * MAP_WIDTH,
    y: ((MAP_LAT_TOP - clampedLat) / (MAP_LAT_TOP - MAP_LAT_BOTTOM)) * MAP_HEIGHT,
  };
}

export function gatewayPx(gw: Pick<Gateway, 'location'>): MapPx {
  return projectPx(gw.location.latitude, gw.location.longitude);
}

/** Average position of a set of gateways, in full-map SVG units. */
export function gatewayCentroidPx(gateways: Gateway[]): MapPx | null {
  if (gateways.length === 0) return null;
  let lat = 0;
  let lon = 0;
  for (const gw of gateways) {
    lat += gw.location.latitude;
    lon += gw.location.longitude;
  }
  return projectPx(lat / gateways.length, lon / gateways.length);
}

export function toViewPercent(px: MapPx, view: MapView = FULL_VIEW): MapPoint {
  return {
    left: ((px.x - view.x) / view.width) * 100,
    top: ((px.y - view.y) / view.height) * 100,
  };
}

export function project(lat: number, lon: number): MapPoint {
  return toViewPercent(projectPx(lat, lon));
}

export function gatewayPoint(gw: Pick<Gateway, 'location'>): MapPoint {
  return toViewPercent(gatewayPx(gw));
}

/** Average position of a set of gateways (used for country dots). */
export function gatewayCentroid(gateways: Gateway[]): MapPoint | null {
  const px = gatewayCentroidPx(gateways);
  return px ? toViewPercent(px) : null;
}

export function viewBoxAttr(view: MapView = FULL_VIEW): string {
  return `${view.x} ${view.y} ${view.width} ${view.height}`;
}

/** Max zoom is about 2.8× (view ~119° of longitude wide). */
const MIN_VIEW_WIDTH = 360;
/** Extra room around the markers, in full-map SVG units. */
const PAD_X = 180;
const PAD_Y = 130;

/**
 * Build a cropped view that frames the given points (typically the entry and
 * exit markers). The frame keeps the map's aspect ratio, so `<WorldMap>`
 * simply swaps the viewBox and children are positioned with `toViewPercent`.
 */
export function viewForPoints(points: MapPx[]): MapView {
  if (points.length === 0) return FULL_VIEW;

  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const p of points) {
    if (p.x < minX) minX = p.x;
    if (p.x > maxX) maxX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.y > maxY) maxY = p.y;
  }

  const spanX = maxX - minX;
  const spanY = maxY - minY;
  const neededWidth = Math.max(
    MIN_VIEW_WIDTH,
    spanX + PAD_X,
    (spanY + PAD_Y) * MAP_ASPECT,
  );
  const width = Math.min(MAP_WIDTH, neededWidth);
  const height = width / MAP_ASPECT;

  const cx = (minX + maxX) / 2;
  const cy = (minY + maxY) / 2;
  const x = Math.min(Math.max(0, cx - width / 2), MAP_WIDTH - width);
  const y = Math.min(Math.max(0, cy - height / 2), MAP_HEIGHT - height);

  return { x, y, width, height };
}
