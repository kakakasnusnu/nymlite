import type { ReactNode } from 'react';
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
 * World map backdrop. The frame keeps the SVG's aspect ratio so children
 * (markers, dots) can be absolutely positioned using percentages. Pass a
 * `view` to crop/zoom the map; position children with `toViewPercent`.
 */
export function WorldMap({
  children,
  className,
  view = FULL_VIEW,
}: {
  children?: ReactNode;
  className?: string;
  view?: MapView;
}) {
  const frameClass = ['map-frame', className].filter(Boolean).join(' ');
  return (
    <div
      className={frameClass}
      style={{ aspectRatio: `${MAP_WIDTH} / ${MAP_HEIGHT}` }}
    >
      <svg
        className="world-map"
        viewBox={viewBoxAttr(view)}
        preserveAspectRatio="xMidYMid meet"
        aria-hidden="true"
      >
        <image
          href="/world-map.svg"
          x={0}
          y={0}
          width={MAP_WIDTH}
          height={MAP_HEIGHT}
        />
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
