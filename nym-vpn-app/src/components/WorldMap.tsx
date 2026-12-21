import type { ReactNode } from 'react';
import { WORLD_COUNTRIES } from '../assets/world-countries';
import {
  FULL_VIEW,
  MAP_HEIGHT,
  MAP_LAT_TOP,
  MAP_WIDTH,
  viewBoxAttr,
  type MapView,
} from '../lib/map';

const GRID_LATS = [-30, 0, 30, 60];
const GRID_LONS = [-150, -120, -90, -60, -30, 0, 30, 60, 90, 120, 150];
const SCALE = MAP_WIDTH / 360; // px per degree in SVG units

/**
 * World map backdrop. By default the frame keeps the SVG's aspect ratio so
 * children (markers, dots) can be absolutely positioned using percentages
 * from `toViewPercent`. With `fill`, the frame instead fills its positioned
 * parent; the SVG letterboxes the view inside it and children should use
 * `toStagePercent` to stay aligned.
 *
 * Country shapes come from Natural Earth 110m admin-0 data and can be
 * highlighted via `selectedCountry` / `hoveredCountry`. Clicks are delegated
 * by the parent map stage through each path's `data-country` attribute.
 */
export function WorldMap({
  children,
  className,
  fill = false,
  view = FULL_VIEW,
  selectedCountry = null,
  hoveredCountry = null,
  availableCountries = null,
}: {
  children?: ReactNode;
  className?: string;
  /** Fill the positioned parent instead of using the map's aspect ratio. */
  fill?: boolean;
  view?: MapView;
  selectedCountry?: string | null;
  hoveredCountry?: string | null;
  /** Countries that have selectable gateways; rendered slightly brighter. */
  availableCountries?: ReadonlySet<string> | null;
}) {
  const frameClass = ['map-frame', fill ? 'fill' : '', className]
    .filter(Boolean)
    .join(' ');
  const selected = selectedCountry?.toLowerCase() ?? null;
  const hovered = hoveredCountry?.toLowerCase() ?? null;
  return (
    <div
      className={frameClass}
      style={fill ? undefined : { aspectRatio: `${MAP_WIDTH} / ${MAP_HEIGHT}` }}
    >
      <svg
        className="world-map"
        viewBox={viewBoxAttr(view)}
        preserveAspectRatio="xMidYMid meet"
        aria-hidden="true"
      >
        <g className="wm-countries">
          {WORLD_COUNTRIES.map((country) => {
            const code = country.code.toLowerCase();
            const cls =
              code === selected
                ? 'wm-country selected'
                : code === hovered
                  ? 'wm-country hovered'
                  : availableCountries?.has(country.code)
                    ? 'wm-country available'
                    : 'wm-country';
            return (
              <path
                key={country.code}
                data-country={country.code}
                className={cls}
                d={country.d}
              />
            );
          })}
        </g>
        <g className="wm-grid">
          {GRID_LATS.map((lat) => {
            const y = (MAP_LAT_TOP - lat) * SCALE;
            return (
              <line
                key={`lat-${lat}`}
                x1={0}
                x2={MAP_WIDTH}
                y1={y}
                y2={y}
              />
            );
          })}
          {GRID_LONS.map((lon) => {
            const x = (lon + 180) * SCALE;
            return (
              <line
                key={`lon-${lon}`}
                x1={x}
                x2={x}
                y1={0}
                y2={MAP_HEIGHT}
              />
            );
          })}
        </g>
      </svg>
      {children}
    </div>
  );
}
