import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import type {
  Gateway,
  GatewaysByCountry,
  Hop,
  SelectedNode,
} from '../types/tauri';
import { useApp } from '../store/app';
import {
  ClassFilter,
  classCounts,
  gatewayClass,
  isAutoNode,
  isGatewayNode,
  matchesFilter,
  resolveNode,
  typeForHop,
} from '../lib/nodes';
import {
  FULL_VIEW,
  MAP_WIDTH,
  MIN_ZOOM_WIDTH,
  gatewayCentroidPx,
  toViewPercent,
  zoomFactor,
  type MapPx,
} from '../lib/map';
import { useMapViewport } from '../lib/use-map-viewport';
import { WorldMap } from '../components/WorldMap';
import { Flag } from '../components/Flag';
import { HelpTip } from '../components/HelpTip';
import {
  AlertIcon,
  BoltIcon,
  CheckIcon,
  ChevronRightIcon,
  FitIcon,
  GlobeIcon,
  HomeIcon,
  InfoIcon,
  LayersIcon,
  ListIcon,
  MapIcon,
  MinusIcon,
  PinIcon,
  PlusIcon,
  SearchIcon,
  ServerIcon,
  XIcon,
} from '../components/Icons';

const DEFAULT_AUTO: SelectedNode = {
  auto: { exclude_user_country: true, exclude_entry_point_country: true },
};

const VIEW_KEY = 'nymlite.locations-view';
type ViewMode = 'map' | 'list';

function loadViewMode(): ViewMode {
  try {
    const v = localStorage.getItem(VIEW_KEY);
    if (v === 'map' || v === 'list') return v;
  } catch {
    // ignore storage failures
  }
  return 'map';
}

function saveViewMode(mode: ViewMode): void {
  try {
    localStorage.setItem(VIEW_KEY, mode);
  } catch {
    // ignore storage failures
  }
}

function gwMatches(gw: Gateway, q: string): boolean {
  if (!q) return true;
  return (
    gw.name.toLowerCase().includes(q) ||
    gw.location.city.toLowerCase().includes(q) ||
    gw.location.region.toLowerCase().includes(q) ||
    gw.id.toLowerCase().includes(q) ||
    (gw.asn?.name.toLowerCase().includes(q) ?? false) ||
    (gw.asn?.asn.toLowerCase().includes(q) ?? false)
  );
}

function ScoreBars({ score }: { score: Gateway['wgScore'] }) {
  const on =
    score === 'high' ? 4 : score === 'medium' ? 3 : score === 'low' ? 1 : 0;
  return (
    <span
      className="score-bars"
      data-score={score}
      title={`Performance score: ${score}`}
    >
      {[0, 1, 2, 3].map((i) => (
        <i key={i} className={i < on ? 'on' : ''} />
      ))}
    </span>
  );
}

function ClassBadge({ gw }: { gw: Gateway }) {
  const cls = gatewayClass(gw);
  const label =
    cls === 'residential'
      ? 'Residential'
      : cls === 'datacenter'
        ? 'Datacenter'
        : 'Unknown';
  return (
    <span
      className={`badge ${cls}`}
      title={
        gw.asn ? `${gw.asn.name} (${gw.asn.asn})` : 'ASN information unavailable'
      }
    >
      {label}
    </span>
  );
}

function ClassMix({ counts }: { counts: ReturnType<typeof classCounts> }) {
  const parts: string[] = [];
  if (counts.residential > 0) parts.push(`${counts.residential} residential`);
  if (counts.datacenter > 0) parts.push(`${counts.datacenter} datacenter`);
  if (counts.unknown > 0) parts.push(`${counts.unknown} unknown`);
  return (
    <span className="class-mix" aria-label={parts.join(', ') || 'No gateways'}>
      {counts.residential > 0 && (
        <span className="mix-chip res">
          <i />
          {counts.residential} Res
        </span>
      )}
      {counts.datacenter > 0 && (
        <span className="mix-chip dc">
          <i />
          {counts.datacenter} DC
        </span>
      )}
      {counts.unknown > 0 && (
        <span className="mix-chip unk">
          <i />
          {counts.unknown} Unk
        </span>
      )}
    </span>
  );
}

type CountryGroup = {
  country: GatewaysByCountry['country'];
  all: Gateway[];
  filtered: Gateway[];
  point: MapPx | null;
};

type PickHandlers = {
  onSelectCountry: (code: string) => void;
  onSelectRegion: (region: string) => void;
  onSelectGateway: (gw: Gateway) => void;
};

function StateCard({
  loading,
  filterActive,
  pref,
  onClearFilters,
}: {
  loading: boolean;
  filterActive: boolean;
  pref: ClassFilter;
  onClearFilters: () => void;
}) {
  if (loading) {
    return (
      <div className="empty map-empty-card">
        <div className="spinner" />
        <span>Fetching gateways…</span>
      </div>
    );
  }
  return (
    <div className="empty map-empty-card">
      <GlobeIcon />
      <strong>
        {filterActive
          ? `No ${pref} gateways match your filters`
          : 'No gateways match your search'}
      </strong>
      <span>
        {filterActive && pref === 'residential'
          ? 'Residential gateways are few and may not be available in every region or mode.'
          : 'Try a different country, city or gateway name.'}
      </span>
      <button
        type="button"
        className="btn sm"
        style={{ marginTop: 8 }}
        onClick={onClearFilters}
      >
        Show all gateways
      </button>
    </div>
  );
}

/* ── map view ─────────────────────────────────────────────────────────── */

type DragState = {
  pointerId: number;
  lastX: number;
  lastY: number;
  startX: number;
  startY: number;
  moved: boolean;
  /** Country under the pointer when the press began (capture retargets up). */
  country: string | null;
};

const WORLD_EPSILON = 0.5;

function LocationMapView({
  groups,
  availableCodes,
  hop,
  type,
  view,
  pref,
  filterActive,
  loadingBlock,
  showEmpty,
  selectedCode,
  selectedAuto,
  selectedRandom,
  onSelectAuto,
  onSelectRandom,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
  onClearFilters,
}: PickHandlers & {
  onSelectAuto: () => void;
  onSelectRandom: () => void;
  groups: CountryGroup[];
  availableCodes: ReadonlySet<string>;
  hop: Hop;
  type: Gateway['type'];
  view: ReturnType<typeof resolveNode> | null;
  pref: ClassFilter;
  filterActive: boolean;
  loadingBlock: boolean;
  showEmpty: boolean;
  selectedCode: string | null;
  selectedAuto: boolean;
  selectedRandom: boolean;
  onClearFilters: () => void;
}) {
  const {
    view: mapView,
    zoomAt,
    zoomBy,
    panByFraction,
    fitWorld,
  } = useMapViewport(FULL_VIEW);
  const stageRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<DragState | null>(null);
  const [dragging, setDragging] = useState(false);
  const [hoveredCode, setHoveredCode] = useState<string | null>(null);
  const [activeCode, setActiveCode] = useState<string | null>(null);

  const panel = activeCode
    ? (groups.find((g) => g.country.code === activeCode) ?? null)
    : null;

  const codeByLower = useMemo(
    () => new Map(groups.map((g) => [g.country.code.toLowerCase(), g.country.code])),
    [groups],
  );

  useEffect(() => {
    if (activeCode && !codeByLower.has(activeCode.toLowerCase())) {
      setActiveCode(null);
    }
  }, [activeCode, codeByLower]);

  useEffect(() => {
    if (!activeCode) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setActiveCode(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [activeCode]);

  // Wheel zoom needs a non-passive native listener so the page does not scroll.
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) return;
      const fx = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
      const fy = Math.min(1, Math.max(0, (e.clientY - rect.top) / rect.height));
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? rect.height : 1;
      const factor = Math.min(
        2,
        Math.max(0.5, Math.exp(-e.deltaY * unit * 0.0018)),
      );
      zoomAt(factor, fx, fy, false);
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [zoomAt]);

  const isWorld = mapView.width >= MAP_WIDTH - WORLD_EPSILON;
  const atMinZoom = mapView.width <= MIN_ZOOM_WIDTH + WORLD_EPSILON;

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.target as Element;
    if (target.closest('button, a, input, [data-map-ui]')) return;
    const raw = target
      .closest('[data-country]')
      ?.getAttribute('data-country')
      ?.toLowerCase();
    // Capture from the start so the release (and a drag leaving the stage) is
    // always delivered here. While not moved, pointer events still report the
    // path under the cursor; once dragging starts they are retargeted here and
    // `drag.country` is cleared.
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = {
      pointerId: e.pointerId,
      lastX: e.clientX,
      lastY: e.clientY,
      startX: e.clientX,
      startY: e.clientY,
      moved: false,
      country: raw ? (codeByLower.get(raw) ?? null) : null,
    };
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) {
      const raw = (e.target as Element)
        .closest?.('[data-country]')
        ?.getAttribute('data-country')
        ?.toLowerCase();
      setHoveredCode(raw ? (codeByLower.get(raw) ?? null) : null);
      return;
    }
    if (drag.pointerId !== e.pointerId) return;

    if (
      !drag.moved &&
      Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) > 4
    ) {
      drag.moved = true;
      drag.country = null;
      setDragging(true);
      setHoveredCode(null);
    }
    if (!drag.moved) return;

    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    panByFraction(
      -(e.clientX - drag.lastX) / rect.width,
      -(e.clientY - drag.lastY) / rect.height,
    );
    drag.lastX = e.clientX;
    drag.lastY = e.clientY;
  };

  const releaseDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    return drag;
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = releaseDrag(e);
    if (!drag) return;
    if (drag.moved) {
      // Refresh the hover highlight under the cursor after a pan.
      const el = document.elementFromPoint(e.clientX, e.clientY);
      const raw = el
        ?.closest('[data-country]')
        ?.getAttribute('data-country')
        ?.toLowerCase();
      setHoveredCode(raw ? (codeByLower.get(raw) ?? null) : null);
      return;
    }
    if (!drag.country) return;
    const code = drag.country;
    setActiveCode(code);
    onSelectCountry(code);
  };

  const onPointerCancel = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    setHoveredCode(null);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === '+' || e.key === '=') {
      e.preventDefault();
      zoomBy(1.4, true);
    } else if (e.key === '-' || e.key === '_') {
      e.preventDefault();
      zoomBy(1 / 1.4, true);
    } else if (e.key === '0') {
      e.preventDefault();
      fitWorld(true);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      panByFraction(-0.12, 0);
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      panByFraction(0.12, 0);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      panByFraction(0, -0.12);
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      panByFraction(0, 0.12);
    }
  };

  const onDoubleClick = (e: ReactPointerEvent<HTMLDivElement>) => {
    const target = e.target as Element;
    if (target.closest('button, [data-map-ui]')) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    const fx = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const fy = Math.min(1, Math.max(0, (e.clientY - rect.top) / rect.height));
    zoomAt(1.8, fx, fy, true);
  };

  return (
    <div className="loc-layout">
      <div
        ref={stageRef}
        className={`loc-stage ${dragging ? 'dragging' : ''} ${
          hoveredCode ? 'pointing' : ''
        }`}
        tabIndex={0}
        role="group"
        aria-label="World map. Drag to pan, scroll to zoom, or select a highlighted country or dot."
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onPointerLeave={() => {
          if (!dragRef.current) setHoveredCode(null);
        }}
        onDoubleClick={onDoubleClick}
        onKeyDown={onKeyDown}
      >
        <WorldMap
          className="loc-map"
          view={mapView}
          selectedCountry={selectedCode}
          hoveredCountry={hoveredCode}
          availableCountries={availableCodes}
        >
          {groups.map(({ country, filtered, point }) => {
            if (!point) return null;
            const pos = toViewPercent(point, mapView);
            if (
              pos.left < -3 ||
              pos.left > 103 ||
              pos.top < -5 ||
              pos.top > 105
            ) {
              return null;
            }
            const counts = classCounts(filtered);
            const dotClass =
              counts.residential > 0
                ? counts.datacenter > 0
                  ? 'mix'
                  : 'res'
                : counts.datacenter > 0
                  ? 'dc'
                  : 'unk';
            const size = Math.round(
              8 + Math.min(10, Math.log2(filtered.length + 1) * 2.4),
            );
            const selected = selectedCode === country.code;
            const active = activeCode === country.code;
            return (
              <button
                key={country.code}
                type="button"
                className={`loc-dot ${dotClass} ${selected ? 'selected' : ''} ${
                  active ? 'active' : ''
                }`}
                style={
                  {
                    left: `${pos.left}%`,
                    top: `${pos.top}%`,
                    '--dot-size': `${size}px`,
                  } as CSSProperties
                }
                aria-label={`${country.name}: ${filtered.length} ${
                  filtered.length === 1 ? 'gateway' : 'gateways'
                }`}
                aria-pressed={selected}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={(e) => {
                  e.stopPropagation();
                  setActiveCode(country.code);
                  onSelectCountry(country.code);
                }}
              >
                <span className="loc-dot-pin" />
              </button>
            );
          })}
        </WorldMap>

        <div className="map-tools" data-map-ui>
          <button
            type="button"
            className={`map-pill ${selectedAuto ? 'active' : ''}`}
            onClick={() => {
              setActiveCode(null);
              onSelectAuto();
            }}
            aria-pressed={selectedAuto}
            title="Let the service pick the fastest gateway"
          >
            <BoltIcon />
            Automatic
          </button>
          <button
            type="button"
            className={`map-pill ${selectedRandom ? 'active' : ''}`}
            onClick={() => {
              setActiveCode(null);
              onSelectRandom();
            }}
            aria-pressed={selectedRandom}
            title="Pick a random gateway for every connection"
          >
            <LayersIcon />
            Random
          </button>
        </div>

        <div className="map-legend" aria-hidden="true">
          <span>
            <i className="legend-dot res" /> Residential
          </span>
          <span>
            <i className="legend-dot dc" /> Datacenter
          </span>
          <span className="legend-hint">Drag to pan · Scroll to zoom</span>
        </div>

        <div
          className="map-zoom"
          data-map-ui
          role="group"
          aria-label="Map zoom controls"
        >
          <button
            type="button"
            className="map-zoom-btn"
            onClick={() => zoomBy(1.45, true)}
            disabled={atMinZoom}
            aria-label="Zoom in"
            title="Zoom in (+)"
          >
            <PlusIcon />
          </button>
          <span className="map-zoom-level" aria-live="polite">
            {Math.round(zoomFactor(mapView) * 100)}%
          </span>
          <button
            type="button"
            className="map-zoom-btn"
            onClick={() => zoomBy(1 / 1.45, true)}
            disabled={isWorld}
            aria-label="Zoom out"
            title="Zoom out (−)"
          >
            <MinusIcon />
          </button>
          <span className="map-zoom-sep" aria-hidden="true" />
          <button
            type="button"
            className="map-zoom-btn fit"
            onClick={() => fitWorld(true)}
            disabled={isWorld}
            aria-label="Fit full world map"
            title="Show the full world (0)"
          >
            <FitIcon />
            <span>Fit</span>
          </button>
        </div>

        {loadingBlock && (
          <div className="map-overlay">
            <StateCard
              loading
              filterActive={filterActive}
              pref={pref}
              onClearFilters={onClearFilters}
            />
          </div>
        )}
        {showEmpty && (
          <div className="map-overlay">
            <StateCard
              loading={false}
              filterActive={filterActive}
              pref={pref}
              onClearFilters={onClearFilters}
            />
          </div>
        )}
      </div>

      <aside className="loc-rail">
        {panel ? (
          <CountryPanel
            group={panel}
            hop={hop}
            type={type}
            view={view}
            onClose={() => setActiveCode(null)}
            onSelectCountry={() => onSelectCountry(panel.country.code)}
            onSelectRegion={onSelectRegion}
            onSelectGateway={onSelectGateway}
          />
        ) : (
          <div className="rail-empty">
            <div className="rail-empty-icon">
              <GlobeIcon />
            </div>
            <strong>Explore locations</strong>
            <p>
              Select a dot or a highlighted country on the map to see its
              regions and gateways.
            </p>
            <div className="rail-tips">
              <span>
                <b>Scroll</b> to zoom
              </span>
              <span>
                <b>Drag</b> to pan
              </span>
              <span>
                <b>Double-click</b> to zoom in
              </span>
            </div>
          </div>
        )}
      </aside>
    </div>
  );
}

/* ── list view ────────────────────────────────────────────────────────── */

function LocationListView({
  groups,
  hop,
  type,
  view,
  pref,
  filterActive,
  loadingBlock,
  showEmpty,
  hasList,
  selectedCode,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
  onClearFilters,
}: PickHandlers & {
  groups: CountryGroup[];
  hop: Hop;
  type: Gateway['type'];
  view: ReturnType<typeof resolveNode> | null;
  pref: ClassFilter;
  filterActive: boolean;
  loadingBlock: boolean;
  showEmpty: boolean;
  hasList: boolean;
  selectedCode: string | null;
  onClearFilters: () => void;
}) {
  const [activeCode, setActiveCode] = useState<string | null>(null);

  useEffect(() => {
    if (
      activeCode &&
      !groups.some((g) => g.country.code === activeCode)
    ) {
      setActiveCode(null);
    }
  }, [activeCode, groups]);

  useEffect(() => {
    if (!activeCode) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setActiveCode(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [activeCode]);

  if (loadingBlock || showEmpty || !hasList) {
    return (
      <div className="loc-list-state">
        <StateCard
          loading={loadingBlock}
          filterActive={filterActive}
          pref={pref}
          onClearFilters={onClearFilters}
        />
      </div>
    );
  }

  return (
    <div className="loc-list">
      {groups.map((group) => {
        const { country, filtered } = group;
        const expanded = activeCode === country.code;
        const selected = selectedCode === country.code;
        const countrySelected =
          view?.kind === 'country' && view.countryCode === country.code;
        const counts = classCounts(filtered);
        return (
          <div
            key={country.code}
            className={`loc-row-group ${expanded ? 'open' : ''} ${
              selected ? 'selected' : ''
            }`}
          >
            <button
              type="button"
              className="loc-row"
              aria-expanded={expanded}
              aria-controls={`loc-detail-${country.code}`}
              onClick={() => setActiveCode(expanded ? null : country.code)}
            >
              <ChevronRightIcon className="loc-row-chevron" />
              <Flag code={country.code} alt="" className="loc-row-flag" />
              <span className="loc-row-name truncate">{country.name}</span>
              {selected && (
                <span className="badge neutral loc-row-selected">
                  <CheckIcon width={11} height={11} /> Selected
                </span>
              )}
              <span className="loc-row-mix">
                <ClassMix counts={counts} />
              </span>
              <span className="loc-row-count">
                {filtered.length}{' '}
                {filtered.length === 1 ? 'gateway' : 'gateways'}
              </span>
            </button>
            {expanded && (
              <div className="loc-row-detail" id={`loc-detail-${country.code}`}>
                <div className="loc-row-actions">
                  <span className="muted">
                    Pick a whole country, a region, or pin a specific gateway.
                  </span>
                  <button
                    type="button"
                    className={`btn sm ${countrySelected ? '' : 'primary'}`}
                    onClick={() => onSelectCountry(country.code)}
                    disabled={countrySelected}
                  >
                    {countrySelected ? (
                      <>
                        <CheckIcon width={13} height={13} /> Country selected
                      </>
                    ) : (
                      'Use whole country'
                    )}
                  </button>
                </div>
                <CountryRegions
                  group={group}
                  hop={hop}
                  type={type}
                  view={view}
                  onSelectRegion={onSelectRegion}
                  onSelectGateway={onSelectGateway}
                />
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

/* ── country details used by map rail and list rows ───────────────────── */

function CountryPanel({
  group,
  hop,
  type,
  view,
  onClose,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
}: {
  group: CountryGroup;
  hop: Hop;
  type: Gateway['type'];
  view: ReturnType<typeof resolveNode> | null;
  onClose: () => void;
  onSelectCountry: () => void;
  onSelectRegion: (region: string) => void;
  onSelectGateway: (gw: Gateway) => void;
}) {
  const { country, all, filtered } = group;
  const countrySelected =
    view?.kind === 'country' && view.countryCode === country.code;
  const counts = classCounts(filtered);

  return (
    <div className="country-panel" role="region" aria-label={`${country.name} locations`}>
      <div className="panel-head">
        <Flag code={country.code} alt="" variant="flag" className="flag" />
        <div className="country-panel-title">
          <div className="panel-title">{country.name}</div>
          <div className="panel-sub">
            {filtered.length}
            {filtered.length !== all.length ? ` of ${all.length}` : ''}{' '}
            {filtered.length === 1 ? 'gateway' : 'gateways'}
            {counts.residential > 0
              ? ` · ${counts.residential} residential`
              : ''}
            {counts.datacenter > 0 ? ` · ${counts.datacenter} datacenter` : ''}
            {counts.unknown > 0 ? ` · ${counts.unknown} unknown` : ''}
          </div>
        </div>
        <div className="panel-actions">
          <button
            type="button"
            className="icon-btn"
            onClick={onClose}
            aria-label="Close country details"
            title="Close (Esc)"
          >
            <XIcon />
          </button>
        </div>
      </div>

      <div className="country-panel-action">
        <button
          type="button"
          className={`btn sm ${countrySelected ? '' : 'primary'}`}
          onClick={onSelectCountry}
          disabled={countrySelected}
        >
          {countrySelected ? (
            <>
              <CheckIcon width={13} height={13} /> Country selected
            </>
          ) : (
            'Use whole country'
          )}
        </button>
      </div>

      <div className="sheet-body">
        <CountryRegions
          group={group}
          hop={hop}
          type={type}
          view={view}
          onSelectRegion={onSelectRegion}
          onSelectGateway={onSelectGateway}
        />
      </div>
    </div>
  );
}

function CountryRegions({
  group,
  hop,
  type,
  view,
  onSelectRegion,
  onSelectGateway,
}: {
  group: CountryGroup;
  hop: Hop;
  type: Gateway['type'];
  view: ReturnType<typeof resolveNode> | null;
  onSelectRegion: (region: string) => void;
  onSelectGateway: (gw: Gateway) => void;
}) {
  const { country, filtered } = group;
  const isExit = hop === 'exit';

  // Group filtered gateways by region name.
  const regions = new Map<string, Gateway[]>();
  for (const gw of filtered) {
    const key = gw.location.region || gw.location.city || 'Other';
    const arr = regions.get(key);
    if (arr) arr.push(gw);
    else regions.set(key, [gw]);
  }
  const regionNames = [...regions.keys()].sort((a, b) => a.localeCompare(b));

  return (
    <>
      {regionNames.map((name) => {
        const gws = regions.get(name) ?? [];
        const regionSelected =
          view?.kind === 'region' &&
          view.countryCode === country.code &&
          view.title === name;
        return (
          <div className="region-block" key={name}>
            <div className="region-head">
              <span>{name}</span>
              <span className="badge neutral">{gws.length}</span>
              <div className="spacer" />
              <button
                type="button"
                className={`btn sm ${regionSelected ? '' : 'ghost'}`}
                onClick={() => onSelectRegion(name)}
                disabled={regionSelected}
                title={
                  isExit
                    ? `Use a gateway in ${name} as exit`
                    : `Use a gateway in ${name} as entry`
                }
              >
                {regionSelected ? (
                  <>
                    <CheckIcon width={12} height={12} /> Selected
                  </>
                ) : (
                  'Use region'
                )}
              </button>
            </div>
            {gws.map((gw) => {
              const selected =
                view?.kind === 'gateway' &&
                view.gateway?.id === gw.id &&
                view.countryCode === country.code;
              const score = type === 'wg' ? gw.wgScore : gw.mxScore;
              return (
                <div
                  className={`gw-row ${selected ? 'selected' : ''}`}
                  key={gw.id}
                >
                  <div className="gw-main">
                    <div className="gw-name">
                      <span className="truncate">{gw.name}</span>
                      <ClassBadge gw={gw} />
                      {selected && (
                        <span className="badge neutral">
                          <PinIcon width={11} height={11} /> Pinned
                        </span>
                      )}
                    </div>
                    <div className="gw-meta">
                      <span>{gw.location.city}</span>
                      <span className="sep">·</span>
                      <span className="mono">{gw.id.slice(0, 10)}</span>
                      {gw.asn && (
                        <>
                          <span className="sep">·</span>
                          <span title={`ASN ${gw.asn.asn}`}>
                            {gw.asn.name} ({gw.asn.asn})
                          </span>
                        </>
                      )}
                      {gw.wgPerformance && (
                        <>
                          <span className="sep">·</span>
                          <span title="Load">
                            load {gw.wgPerformance.load}
                          </span>
                          <span className="sep">·</span>
                          <span title="Uptime over the last 24 hours">
                            {Math.round(gw.wgPerformance.uptime24h * 100)}% up
                          </span>
                        </>
                      )}
                    </div>
                  </div>
                  <span className="row gap-6" title={`Score: ${score}`}>
                    <ScoreBars score={score} />
                  </span>
                  <button
                    type="button"
                    className={`btn sm ${selected ? '' : 'primary'}`}
                    onClick={() => onSelectGateway(gw)}
                    disabled={selected}
                    title={
                      isExit
                        ? 'Pin this exit gateway. Pinning clears the automatic class restriction.'
                        : 'Pin this entry gateway.'
                    }
                  >
                    {selected ? (
                      <>
                        <CheckIcon width={12} height={12} /> Selected
                      </>
                    ) : (
                      <>
                        {isExit ? <PinIcon width={12} height={12} /> : null}
                        {isExit ? 'Pin exit' : 'Select'}
                      </>
                    )}
                  </button>
                </div>
              );
            })}
          </div>
        );
      })}
    </>
  );
}

/* ── main locations screen ────────────────────────────────────────────── */

export function LocationsScreen({
  hop,
  onHopChange,
}: {
  hop: Hop;
  onHopChange: (hop: Hop) => void;
}) {
  const config = useApp((s) => s.config);
  const exitClassPref = useApp((s) => s.exitClassPref);
  const selectNode = useApp((s) => s.selectNode);
  const selectExitClass = useApp((s) => s.selectExitClass);
  const ensureGatewaysForMode = useApp((s) => s.ensureGatewaysForMode);
  const loadGateways = useApp((s) => s.loadGateways);

  const mode = config?.vpnMode ?? 'wg';
  const type = typeForHop(mode, hop);
  const list = useApp((s) => s.gateways[type]);
  const loading = useApp((s) => s.gatewaysLoading[type] ?? false);
  const error = useApp((s) => s.gatewaysError[type]);

  const [query, setQuery] = useState('');
  const [viewMode, setViewMode] = useState<ViewMode>(loadViewMode);

  useEffect(() => {
    ensureGatewaysForMode(mode);
  }, [mode, ensureGatewaysForMode]);

  const changeView = (next: ViewMode) => {
    setViewMode(next);
    saveViewMode(next);
  };

  const currentNode: SelectedNode | null = config
    ? hop === 'entry'
      ? config.entryNode
      : config.exitNode
    : null;

  const pref: ClassFilter = exitClassPref;
  const filterActive = pref !== 'any';
  const isExit = hop === 'exit';

  // The class filter is enforced by the daemon only for auto/country/region
  // exits. Pinned exits and entry selection are browse-only.
  const liveFilter =
    isExit &&
    currentNode !== null &&
    !isGatewayNode(currentNode) &&
    currentNode !== 'random';

  const view = useMemo(
    () => (currentNode ? resolveNode(currentNode, list) : null),
    [currentNode, list],
  );

  const groups: CountryGroup[] = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (list ?? [])
      .map((c) => {
        const countryMatches =
          !q ||
          c.country.name.toLowerCase().includes(q) ||
          c.country.code.toLowerCase() === q;
        const filtered = c.gateways.filter(
          (g) =>
            matchesFilter(gatewayClass(g), pref) &&
            (countryMatches || gwMatches(g, q)),
        );
        return {
          country: c.country,
          all: c.gateways,
          filtered,
          point: gatewayCentroidPx(c.gateways),
        };
      })
      .filter((g) => g.filtered.length > 0);
  }, [list, pref, query]);

  const availableCodes = useMemo(
    () => new Set(groups.map((g) => g.country.code)),
    [groups],
  );

  const totals = useMemo(
    () => classCounts(list?.flatMap((c) => c.gateways) ?? []),
    [list],
  );

  const loadingBlock = loading && !list;
  const showEmpty = !loadingBlock && !!list && groups.length === 0;
  const selectedAuto = currentNode !== null && isAutoNode(currentNode);
  const selectedRandom = currentNode === 'random';
  const selectedCode = view?.countryCode ?? null;

  const pickAuto = () => {
    const node = selectedAuto && currentNode ? currentNode : DEFAULT_AUTO;
    void selectNode(hop, node);
  };

  const pickRandom = () => {
    void selectNode(hop, 'random');
  };

  const handleSelectCountry = (code: string) => {
    void selectNode(hop, { country: { code } });
  };

  const handleSelectRegion = (region: string) => {
    void selectNode(hop, { region });
  };

  const handleSelectGateway = (gw: Gateway) => {
    void selectNode(hop, { gateway: { id: gw.id } });
  };

  const clearFilters = () => {
    setQuery('');
    void selectExitClass('any');
  };

  return (
    <div className="page loc-page">
      <div className="page-head">
        <div>
          <h1 className="page-title">Locations</h1>
          <p className="page-sub">
            {isExit
              ? 'Choose where your traffic leaves the network.'
              : 'Choose where your encrypted connection enters the network.'}
          </p>
        </div>
        <div className="spacer" />
        <div className="loc-head-tools">
          <div className="segmented view-toggle" role="radiogroup" aria-label="Locations view">
            <button
              type="button"
              role="radio"
              aria-checked={viewMode === 'map'}
              className={viewMode === 'map' ? 'active' : ''}
              onClick={() => changeView('map')}
            >
              <MapIcon /> Map
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={viewMode === 'list'}
              className={viewMode === 'list' ? 'active' : ''}
              onClick={() => changeView('list')}
            >
              <ListIcon /> List
            </button>
          </div>
          <div className="segmented" role="radiogroup" aria-label="Hop">
            <button
              type="button"
              role="radio"
              aria-checked={hop === 'entry'}
              className={hop === 'entry' ? 'active' : ''}
              onClick={() => onHopChange('entry')}
            >
              Entry
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={hop === 'exit'}
              className={hop === 'exit' ? 'active' : ''}
              onClick={() => onHopChange('exit')}
            >
              Exit
            </button>
          </div>
        </div>
      </div>

      <div className="loc-controls">
        <div className="search loc-search">
          <SearchIcon />
          <input
            className="input"
            placeholder="Search country, city, gateway or ASN"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Search gateways"
          />
        </div>

        <div className="row gap-8 loc-class">
          <span className="muted loc-class-label">Gateway class</span>
          <div
            className="segmented accent"
            role="radiogroup"
            aria-label="Gateway class filter"
          >
            {(
              [
                { v: 'any', label: 'Any' },
                { v: 'residential', label: 'Residential' },
                { v: 'datacenter', label: 'Datacenter' },
              ] as const
            ).map((o) => (
              <button
                key={o.v}
                type="button"
                role="radio"
                aria-checked={pref === o.v}
                className={pref === o.v ? 'active' : ''}
                title={
                  o.v === 'any'
                    ? 'No class restriction'
                    : `Only ${o.label.toLowerCase()} gateways`
                }
                onClick={() => void selectExitClass(o.v)}
              >
                {o.label}
              </button>
            ))}
          </div>
          <HelpTip label="How gateway classes work">
            Gateway class comes from the operator&apos;s ASN (ipinfo), not the
            server&apos;s physical location. Residential means a residential
            ASN, Datacenter means hosting/other, and gateways without ASN data
            are shown as Unknown and excluded from both restricted filters.
          </HelpTip>
        </div>

        <div className="spacer" />

        <div className="row gap-6">
          <span className="count-chip res" title="Residential gateways">
            <HomeIcon />
            {totals.residential}
          </span>
          <span className="count-chip dc" title="Datacenter gateways">
            <ServerIcon />
            {totals.datacenter}
          </span>
        </div>
      </div>

      {filterActive && (
        <div className="banner info loc-hint">
          <InfoIcon />
          <div>
            {!isExit ? (
              <>
                The class filter is <b>browse-only for entry gateways</b>.
                Automatic entry selection ignores it — pick a country or gateway
                to use one of the gateways shown.
              </>
            ) : liveFilter ? (
              <>
                Automatic exit selection is limited to{' '}
                <b>
                  {pref === 'residential' ? 'residential' : 'datacenter'}
                </b>{' '}
                ASNs. Pinning a specific exit gateway overrides this restriction.
                Changes apply from your next connection.
              </>
            ) : (
              <>
                Your exit is{' '}
                {selectedRandom ? 'set to random' : 'pinned to a specific gateway'},
                so this filter only narrows the map and lists below. Choose
                Automatic, a country or a region to apply it to automatic exit
                selection.
              </>
            )}
          </div>
        </div>
      )}

      {error && !list && (
        <div className="banner danger loc-hint">
          <AlertIcon />
          <div className="row gap-10" style={{ flex: 1 }}>
            <span style={{ flex: 1 }}>{error}</span>
            <button
              type="button"
              className="btn sm"
              onClick={() => void loadGateways(type, true)}
            >
              Retry
            </button>
          </div>
        </div>
      )}

      {viewMode === 'map' ? (
        <LocationMapView
          groups={groups}
          availableCodes={availableCodes}
          hop={hop}
          type={type}
          view={view}
          pref={pref}
          filterActive={filterActive}
          loadingBlock={loadingBlock}
          showEmpty={showEmpty}
          selectedCode={selectedCode}
          selectedAuto={selectedAuto}
          selectedRandom={selectedRandom}
          onSelectCountry={handleSelectCountry}
          onSelectRegion={handleSelectRegion}
          onSelectGateway={handleSelectGateway}
          onClearFilters={clearFilters}
          onSelectAuto={pickAuto}
          onSelectRandom={pickRandom}
        />
      ) : (
        <LocationListView
          groups={groups}
          hop={hop}
          type={type}
          view={view}
          pref={pref}
          filterActive={filterActive}
          loadingBlock={loadingBlock}
          showEmpty={showEmpty}
          hasList={!!list}
          selectedCode={selectedCode}
          onSelectCountry={handleSelectCountry}
          onSelectRegion={handleSelectRegion}
          onSelectGateway={handleSelectGateway}
          onClearFilters={clearFilters}
        />
      )}
    </div>
  );
}
