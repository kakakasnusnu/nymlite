import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react';
import type {
  Gateway,
  GatewaysByCountry,
  Hop,
  SelectedNode,
} from '../types/tauri';
import { useApp, type ClientRegionMark } from '../store/app';
import {
  ClassFilter,
  classCounts,
  gatewayClass,
  isAutoNode,
  isCountryNode,
  isGatewayNode,
  isRegionNode,
  isRandomNode,
  matchesFilter,
  resolveNode,
  typeForHop,
} from '../lib/nodes';
import {
  FULL_VIEW,
  MAP_WIDTH,
  MIN_ZOOM_WIDTH,
  gatewayCentroidPx,
  pixelDeltaToViewFraction,
  pointToViewFraction,
  toStagePercent,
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
  LayersIcon,
  ListIcon,
  MapIcon,
  MinusIcon,
  PlusIcon,
  SearchIcon,
  ServerIcon,
  TargetIcon,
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

function countryKey(code: string): string {
  return `country:${code.toLowerCase()}`;
}

function regionKey(countryCode: string, region: string): string {
  return `region:${countryCode.toLowerCase()}:${region}`;
}

function gatewayRegionKey(gw: Pick<Gateway, 'location'>): string {
  return gw.location.region || gw.location.city || 'Other';
}

function gatewayKey(id: string): string {
  return `gateway:${id}`;
}

/** Stable identity for a selection, used to compare drafts with the active node. */
function nodeKey(node: SelectedNode): string {
  if (node === 'random') return 'random';
  if (isAutoNode(node)) {
    return `auto:${node.auto.exclude_user_country ? 1 : 0}:${
      node.auto.exclude_entry_point_country ? 1 : 0
    }`;
  }
  if (isCountryNode(node)) return countryKey(node.country.code);
  // The daemon resolves Region nodes inside the US only.
  if (isRegionNode(node)) return regionKey('US', node.region);
  return gatewayKey(node.gateway.id);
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

type RegionDraft = {
  countryCode: string;
  name: string;
  /** True when the daemon can resolve { region: name } natively (US state). */
  native: boolean;
};

function summarizeSelection(
  node: SelectedNode,
  view: ReturnType<typeof resolveNode>,
  list: GatewaysByCountry[] | undefined,
  region?: RegionDraft | null,
): { title: string; detail: string } {
  if (region) {
    const country =
      list?.find(
        (c) => c.country.code.toLowerCase() === region.countryCode.toLowerCase(),
      )?.country.name ?? region.countryCode.toUpperCase();
    return {
      title: `${country} — ${region.name}`,
      detail: region.native ? 'US state' : 'Random gateway in this region',
    };
  }
  if (isAutoNode(node)) {
    return { title: 'Automatic', detail: view.detail };
  }
  if (isRandomNode(node)) {
    return { title: 'Random', detail: 'Any matching gateway' };
  }
  if (isCountryNode(node)) {
    return { title: view.title, detail: 'Whole country' };
  }
  if (isRegionNode(node)) {
    const code = view.countryCode ?? 'US';
    const country =
      list?.find((c) => c.country.code === code)?.country.name ??
      'United States';
    return {
      title: `${country} — ${view.title}`,
      detail: code === 'US' ? 'US state' : 'Region',
    };
  }
  const gw = view.gateway;
  return {
    title: gw?.name ?? view.title,
    detail: gw ? `${gw.location.city}, ${gw.country.name}` : view.detail,
  };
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

function PickState({ active, staged }: { active: boolean; staged: boolean }) {
  if (active) {
    return (
      <span className="badge neutral pick-badge">
        <CheckIcon width={11} height={11} /> Active
      </span>
    );
  }
  if (staged) {
    return (
      <span className="badge staged pick-badge">
        <CheckIcon width={11} height={11} /> Staged
      </span>
    );
  }
  return null;
}

type CountryGroup = {
  country: GatewaysByCountry['country'];
  all: Gateway[];
  filtered: Gateway[];
  point: MapPx | null;
};

type SelectionHandlers = {
  onSelectCountry: (code: string) => void;
  onSelectRegion: (countryCode: string, name: string, native: boolean) => void;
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

/* ── apply bar ───────────────────────────────────────────────────────── */

function ApplyBar({
  hop,
  draftNode,
  draftView,
  draftRegion,
  list,
  reconnect,
  busy,
  onApply,
  onCancel,
}: {
  hop: Hop;
  draftNode: SelectedNode;
  draftView: ReturnType<typeof resolveNode>;
  draftRegion: RegionDraft | null;
  list: GatewaysByCountry[] | undefined;
  reconnect: boolean;
  busy: boolean;
  onApply: () => void;
  onCancel: () => void;
}) {
  const summary = summarizeSelection(draftNode, draftView, list, draftRegion);

  return (
    <div
      className="apply-bar staged"
      role="region"
      aria-label="Staged selection actions"
    >
      <div className="apply-bar-info" aria-live="polite">
        <span className="apply-bar-eyebrow">Staged {hop} change</span>
        <strong className="apply-bar-title" title={summary.title}>
          {summary.title}
        </strong>
        <span className="apply-bar-detail">{summary.detail}</span>
      </div>
      <div className="apply-bar-actions">
        <button
          type="button"
          className="btn sm ghost"
          onClick={onCancel}
          disabled={busy}
        >
          Cancel
        </button>
        <button
          type="button"
          className="btn sm primary"
          onClick={onApply}
          disabled={busy}
          title={
            reconnect
              ? 'Apply this selection and reconnect the active tunnel'
              : 'Save this selection for the next connection'
          }
        >
          {busy ? 'Applying…' : reconnect ? 'Apply & reconnect' : 'Apply'}
        </button>
      </div>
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
  activeKey,
  activeRegionKey,
  shownKey,
  selectedCode,
  currentCode,
  selectedAuto,
  selectedRandom,
  pref,
  filterActive,
  loadingBlock,
  showEmpty,
  onSelectAuto,
  onSelectRandom,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
  onClearFilters,
  applyBar,
}: SelectionHandlers & {
  onSelectAuto: () => void;
  onSelectRandom: () => void;
  groups: CountryGroup[];
  availableCodes: ReadonlySet<string>;
  hop: Hop;
  type: Gateway['type'];
  activeKey: string | null;
  activeRegionKey: string | null;
  shownKey: string | null;
  pref: ClassFilter;
  filterActive: boolean;
  loadingBlock: boolean;
  showEmpty: boolean;
  selectedCode: string | null;
  currentCode: string | null;
  selectedAuto: boolean;
  selectedRandom: boolean;
  onClearFilters: () => void;
  applyBar: ReactNode;
}) {
  const {
    view: mapView,
    getView,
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
  const [stageSize, setStageSize] = useState({ width: 0, height: 0 });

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

  // Track the stage size for fill-mode dot placement and cursor-anchored zoom.
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => {
      const rect = el.getBoundingClientRect();
      const width = Math.round(rect.width);
      const height = Math.round(rect.height);
      setStageSize((prev) =>
        prev.width === width && prev.height === height
          ? prev
          : { width, height },
      );
    };
    measure();
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', measure);
      return () => window.removeEventListener('resize', measure);
    }
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Wheel zoom needs a non-passive native listener so the page does not scroll.
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) return;
      const { fx, fy } = pointToViewFraction(
        e.clientX - rect.left,
        e.clientY - rect.top,
        rect.width,
        rect.height,
        getView(),
      );
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? rect.height : 1;
      const factor = Math.min(
        2,
        Math.max(0.5, Math.exp(-e.deltaY * unit * 0.0018)),
      );
      zoomAt(factor, fx, fy, false);
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [zoomAt, getView]);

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
    const { fx, fy } = pixelDeltaToViewFraction(
      e.clientX - drag.lastX,
      e.clientY - drag.lastY,
      rect.width,
      rect.height,
      getView(),
    );
    panByFraction(-fx, -fy);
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
    const { fx, fy } = pointToViewFraction(
      e.clientX - rect.left,
      e.clientY - rect.top,
      rect.width,
      rect.height,
      getView(),
    );
    zoomAt(1.8, fx, fy, true);
  };

  const hasStage = stageSize.width > 0 && stageSize.height > 0;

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
          fill
          view={mapView}
          selectedCountry={selectedCode}
          hoveredCountry={hoveredCode}
          availableCountries={availableCodes}
        >
          {groups.map(({ country, filtered, point }) => {
            if (!point || !hasStage) return null;
            const pos = toStagePercent(
              point,
              mapView,
              stageSize.width,
              stageSize.height,
            );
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
            const current = currentCode === country.code;
            const active = activeCode === country.code;
            return (
              <button
                key={country.code}
                type="button"
                className={`loc-dot ${dotClass} ${selected ? 'selected' : ''} ${
                  current ? 'current' : ''
                } ${active ? 'active' : ''}`}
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
                aria-pressed={current}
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
            activeKey={activeKey}
            activeRegionKey={activeRegionKey}
            shownKey={shownKey}
            onClose={() => setActiveCode(null)}
            onSelectCountry={onSelectCountry}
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
              Select a dot or a highlighted country on the map to stage it,
              review its gateways, then apply.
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
        {applyBar}
      </aside>
    </div>
  );
}

/* ── list view ────────────────────────────────────────────────────────── */

function LocationListView({
  groups,
  hop,
  type,
  activeKey,
  activeRegionKey,
  shownKey,
  pref,
  filterActive,
  loadingBlock,
  showEmpty,
  hasList,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
  onClearFilters,
  applyBar,
}: SelectionHandlers & {
  groups: CountryGroup[];
  hop: Hop;
  type: Gateway['type'];
  activeKey: string | null;
  activeRegionKey: string | null;
  shownKey: string | null;
  pref: ClassFilter;
  filterActive: boolean;
  loadingBlock: boolean;
  showEmpty: boolean;
  hasList: boolean;
  onClearFilters: () => void;
  applyBar: ReactNode;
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

  const emptyState = loadingBlock || showEmpty || !hasList;

  return (
    <div className="loc-list-wrap">
      {emptyState ? (
        <div className="loc-list-state">
          <StateCard
            loading={loadingBlock}
            filterActive={filterActive}
            pref={pref}
            onClearFilters={onClearFilters}
          />
        </div>
      ) : (
        <div className="loc-list">
          {groups.map((group) => {
            const { country, filtered } = group;
            const expanded = activeCode === country.code;
            const cKey = countryKey(country.code);
            const active = activeKey === cKey;
            const staged = shownKey === cKey && !active;
            const counts = classCounts(filtered);
            return (
              <div
                key={country.code}
                className={`loc-row-group ${expanded ? 'open' : ''} ${
                  active ? 'active' : ''
                } ${staged ? 'staged' : ''}`}
              >
                <div className="loc-row">
                  <button
                    type="button"
                    className="loc-row-toggle"
                    aria-expanded={expanded}
                    aria-controls={`loc-detail-${country.code}`}
                    aria-label={`${
                      expanded ? 'Collapse' : 'Expand'
                    } ${country.name} gateways`}
                    title={expanded ? 'Collapse gateways' : 'Show gateways'}
                    onClick={() =>
                      setActiveCode(expanded ? null : country.code)
                    }
                  >
                    <ChevronRightIcon className="loc-row-chevron" />
                  </button>
                  <button
                    type="button"
                    className="loc-row-pick"
                    onClick={() => onSelectCountry(country.code)}
                    title={
                      hop === 'exit'
                        ? `Select ${country.name} as a whole country for the exit`
                        : `Select ${country.name} as a whole country for the entry`
                    }
                  >
                    <Flag code={country.code} alt="" className="loc-row-flag" />
                    <span className="loc-row-name truncate">
                      {country.name}
                    </span>
                    {(active || staged) && (
                      <PickState active={active} staged={staged} />
                    )}
                    <span className="loc-row-mix">
                      <ClassMix counts={counts} />
                    </span>
                    <span className="loc-row-count">
                      {filtered.length}{' '}
                      {filtered.length === 1 ? 'gateway' : 'gateways'}
                    </span>
                  </button>
                </div>
                {expanded && (
                  <div
                    className="loc-row-detail"
                    id={`loc-detail-${country.code}`}
                  >
                    <CountryRegions
                      group={group}
                      hop={hop}
                      type={type}
                      activeKey={activeKey}
                      activeRegionKey={activeRegionKey}
                      shownKey={shownKey}
                      onSelectCountry={onSelectCountry}
                      onSelectRegion={onSelectRegion}
                      onSelectGateway={onSelectGateway}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
      {applyBar}
    </div>
  );
}

/* ── country details used by map rail and list rows ───────────────────── */

function CountryPanel({
  group,
  hop,
  type,
  activeKey,
  activeRegionKey,
  shownKey,
  onClose,
  onSelectCountry,
  onSelectRegion,
  onSelectGateway,
}: SelectionHandlers & {
  group: CountryGroup;
  hop: Hop;
  type: Gateway['type'];
  activeKey: string | null;
  activeRegionKey: string | null;
  shownKey: string | null;
  onClose: () => void;
}) {
  const { country, all, filtered } = group;
  const counts = classCounts(filtered);
  const cKey = countryKey(country.code);
  const wholeActive = activeKey === cKey;
  const wholeStaged = shownKey === cKey && !wholeActive;

  return (
    <div
      className="country-panel"
      role="region"
      aria-label={`${country.name} locations`}
    >
      <div className="panel-head">
        <button
          type="button"
          className={`panel-pick ${wholeActive ? 'active' : ''} ${
            wholeStaged ? 'staged' : ''
          }`}
          onClick={() => onSelectCountry(country.code)}
          title={
            hop === 'exit'
              ? `Select ${country.name} as a whole country for the exit`
              : `Select ${country.name} as a whole country for the entry`
          }
        >
          <Flag code={country.code} alt="" variant="flag" className="flag" />
          <span className="country-panel-title">
            <span className="panel-title-row">
              <span className="panel-title">{country.name}</span>
              <PickState active={wholeActive} staged={wholeStaged} />
            </span>
            <span className="panel-sub">
              {filtered.length}
              {filtered.length !== all.length ? ` of ${all.length}` : ''}{' '}
              {filtered.length === 1 ? 'gateway' : 'gateways'}
              {counts.residential > 0
                ? ` · ${counts.residential} residential`
                : ''}
              {counts.datacenter > 0
                ? ` · ${counts.datacenter} datacenter`
                : ''}
              {counts.unknown > 0 ? ` · ${counts.unknown} unknown` : ''}
            </span>
          </span>
        </button>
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

      <div className="sheet-body">
        <CountryRegions
          key={country.code}
          group={group}
          hop={hop}
          type={type}
          activeKey={activeKey}
          activeRegionKey={activeRegionKey}
          shownKey={shownKey}
          onSelectCountry={onSelectCountry}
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
  activeKey,
  activeRegionKey,
  shownKey,
  onSelectRegion,
  onSelectGateway,
}: SelectionHandlers & {
  group: CountryGroup;
  hop: Hop;
  type: Gateway['type'];
  activeKey: string | null;
  activeRegionKey: string | null;
  shownKey: string | null;
}) {
  const { country, all, filtered } = group;
  const isExit = hop === 'exit';
  const isUS = country.code.toUpperCase() === 'US';
  const listIdBase = useId();

  // Group filtered gateways by region name (falling back to city/Other).
  const regions = new Map<string, Gateway[]>();
  for (const gw of filtered) {
    const key = gatewayRegionKey(gw);
    const arr = regions.get(key);
    if (arr) arr.push(gw);
    else regions.set(key, [gw]);
  }
  const regionNames = [...regions.keys()].sort((a, b) => a.localeCompare(b));

  // Region sections start expanded; clicking a header toggles its gateways.
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const toggleRegion = (name: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  return (
    <>
      {regionNames.map((name, index) => {
        const gws = regions.get(name) ?? [];
        // The daemon resolves Region selections natively only for exact US
        // states. Every other region is selected client-side: Apply picks a
        // random gateway from the region group and pins that gateway.
        const allInRegion = all.filter((g) => gatewayRegionKey(g) === name);
        const native =
          isUS &&
          name !== 'Other' &&
          allInRegion.length > 0 &&
          allInRegion.every((g) => g.location.region === name);
        const rKey = regionKey(country.code, name);
        const regionActive =
          activeKey === rKey || activeRegionKey === rKey;
        const regionStaged = shownKey === rKey && !regionActive;
        const isCollapsed = collapsed.has(name);
        const gatewaysId = `${listIdBase}-${index}`;
        return (
          <div
            className={`region-block ${isCollapsed ? 'collapsed' : ''}`}
            key={name}
          >
            <div
              className={`region-head ${regionActive ? 'active' : ''} ${
                regionStaged ? 'staged' : ''
              }`}
            >
              <button
                type="button"
                className="region-toggle"
                aria-expanded={!isCollapsed}
                aria-controls={gatewaysId}
                onClick={() => toggleRegion(name)}
                title={
                  isCollapsed
                    ? `Show gateways in ${name}`
                    : `Hide gateways in ${name}`
                }
              >
                <ChevronRightIcon className="region-chevron" />
                <span className="region-name">{name}</span>
                <span className="badge neutral">{gws.length}</span>
                <span className="spacer" />
                <PickState active={regionActive} staged={regionStaged} />
              </button>
              <button
                type="button"
                className={`region-pick-btn ${
                  regionActive ? 'active' : regionStaged ? 'staged' : ''
                }`}
                onClick={() => onSelectRegion(country.code, name, native)}
                aria-label={`Select ${name} as the ${hop} region`}
                aria-pressed={regionActive}
                title={
                  native
                    ? `Select ${name} as the ${hop} region`
                    : `Select a random gateway in ${name} for the ${hop}`
                }
              >
                <TargetIcon />
              </button>
            </div>
            <div id={gatewaysId} hidden={isCollapsed}>
              {gws.map((gw) => {
                const gKey = gatewayKey(gw.id);
                const active = activeKey === gKey;
                const staged = shownKey === gKey && !active;
                const score = type === 'wg' ? gw.wgScore : gw.mxScore;
                return (
                  <button
                    type="button"
                    className={`gw-row ${active ? 'active' : ''} ${
                      staged ? 'staged' : ''
                    }`}
                    key={gw.id}
                    onClick={() => onSelectGateway(gw)}
                    title={
                      isExit
                        ? `Select ${gw.name} as the exit gateway`
                        : `Select ${gw.name} as the entry gateway`
                    }
                  >
                    <span className="gw-main">
                      <span className="gw-name">
                        <span className="truncate">{gw.name}</span>
                        <ClassBadge gw={gw} />
                      </span>
                      <span className="gw-meta">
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
                      </span>
                    </span>
                    <span className="row gap-6" title={`Score: ${score}`}>
                      <ScoreBars score={score} />
                    </span>
                    <PickState active={active} staged={staged} />
                  </button>
                );
              })}
            </div>
          </div>
        );
      })}
    </>
  );
}

/* ── main locations screen ────────────────────────────────────────────── */

type DraftState = {
  hop: Hop;
  baseKey: string;
  node: SelectedNode;
  /** Present for region choices; client-side regions resolve to a gateway. */
  region?: RegionDraft;
};

function draftSelectionKey(draft: DraftState): string {
  return draft.region
    ? regionKey(draft.region.countryCode, draft.region.name)
    : nodeKey(draft.node);
}

export function LocationsScreen({
  hop,
  onHopChange,
}: {
  hop: Hop;
  onHopChange: (hop: Hop) => void;
}) {
  const config = useApp((s) => s.config);
  const tunnel = useApp((s) => s.tunnel);
  const exitClassPref = useApp((s) => s.exitClassPref);
  const selectNode = useApp((s) => s.selectNode);
  const selectExitClass = useApp((s) => s.selectExitClass);
  const ensureGatewaysForMode = useApp((s) => s.ensureGatewaysForMode);
  const loadGateways = useApp((s) => s.loadGateways);
  const clientRegions = useApp((s) => s.clientRegions);
  const notify = useApp((s) => s.notify);

  const mode = config?.vpnMode ?? 'wg';
  const type = typeForHop(mode, hop);
  const list = useApp((s) => s.gateways[type]);
  const loading = useApp((s) => s.gatewaysLoading[type] ?? false);
  const error = useApp((s) => s.gatewaysError[type]);

  const [query, setQuery] = useState('');
  const [viewMode, setViewMode] = useState<ViewMode>(loadViewMode);
  const [draft, setDraft] = useState<DraftState | null>(null);
  const [applying, setApplying] = useState(false);

  useEffect(() => {
    ensureGatewaysForMode(mode);
  }, [mode, ensureGatewaysForMode]);

  // A draft belongs to a single hop; switching Entry/Exit discards it.
  useEffect(() => {
    setDraft(null);
    setApplying(false);
  }, [hop]);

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

  const activeView = useMemo(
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

  const activeKey = currentNode ? nodeKey(currentNode) : null;
  const currentGatewayId =
    currentNode && isGatewayNode(currentNode) ? currentNode.gateway.id : null;
  const markedRegion = clientRegions[hop];
  const activeRegionMark =
    markedRegion &&
    currentGatewayId &&
    markedRegion.gatewayId === currentGatewayId
      ? markedRegion
      : null;
  const activeRegionKey =
    currentNode && isRegionNode(currentNode)
      ? regionKey('US', currentNode.region)
      : activeRegionMark
        ? regionKey(activeRegionMark.countryCode, activeRegionMark.region)
        : null;

  // A draft is only live while the active selection it was based on remains.
  const activeDraft =
    draft !== null &&
    draft.hop === hop &&
    currentNode !== null &&
    draft.baseKey === nodeKey(currentNode) &&
    draftSelectionKey(draft) !== activeKey &&
    draftSelectionKey(draft) !== activeRegionKey
      ? draft
      : null;

  // Keep showing the staged selection while the apply request is in flight.
  const shownDraft =
    applying && draft && draft.hop === hop ? draft : activeDraft;
  const draftNode = shownDraft ? shownDraft.node : null;
  const draftRegion = shownDraft?.region ?? null;

  const shownNode = draftNode ?? currentNode;
  const shownView = useMemo(
    () => (shownNode ? resolveNode(shownNode, list) : null),
    [shownNode, list],
  );
  const shownKey = shownDraft ? draftSelectionKey(shownDraft) : activeKey;
  const selectedCode = draftRegion?.countryCode ?? shownView?.countryCode ?? null;

  const selectedAuto = shownNode !== null && isAutoNode(shownNode);
  const selectedRandom = shownNode !== null && isRandomNode(shownNode);

  const tunnelActive =
    typeof tunnel === 'object' &&
    tunnel !== null &&
    ('connected' in tunnel || 'connecting' in tunnel);

  const isActiveSelectionKey = (key: string) =>
    key === activeKey || key === activeRegionKey;

  const stageNode = (node: SelectedNode) => {
    if (!currentNode || applying) return;
    const baseKey = nodeKey(currentNode);
    if (isActiveSelectionKey(nodeKey(node))) {
      setDraft(null);
      return;
    }
    setDraft({ hop, baseKey, node });
  };

  const pickAuto = () => {
    const node =
      currentNode !== null && isAutoNode(currentNode)
        ? currentNode
        : DEFAULT_AUTO;
    stageNode(node);
  };

  const pickRandom = () => {
    stageNode('random');
  };

  const handleSelectCountry = (code: string) => {
    stageNode({ country: { code } });
  };

  const handleSelectRegion = (
    countryCode: string,
    name: string,
    native: boolean,
  ) => {
    if (!currentNode || applying) return;
    const key = regionKey(countryCode, name);
    if (isActiveSelectionKey(key)) {
      setDraft(null);
      return;
    }
    setDraft({
      hop,
      baseKey: nodeKey(currentNode),
      node: { region: name },
      region: { countryCode, name, native },
    });
  };

  const handleSelectGateway = (gw: Gateway) => {
    stageNode({ gateway: { id: gw.id } });
  };

  const applyDraft = async () => {
    if (!activeDraft || applying) return;
    setApplying(true);
    let node: SelectedNode = activeDraft.node;
    let regionMark: ClientRegionMark | null = null;
    const region = activeDraft.region;
    if (region) {
      if (region.native) {
        node = { region: region.name };
      } else {
        const countryGroup = groups.find(
          (g) =>
            g.country.code.toLowerCase() === region.countryCode.toLowerCase(),
        );
        const candidates = countryGroup
          ? countryGroup.filtered.filter(
              (gw) => gatewayRegionKey(gw) === region.name,
            )
          : [];
        if (candidates.length === 0) {
          setApplying(false);
          notify({
            kind: 'warn',
            text: `No matching gateways in ${region.name} for the current filters.`,
          });
          return;
        }
        // Client-side regions pin a random gateway from the region's
        // (filtered) gateway group; a new Apply rolls again.
        const gw = candidates[Math.floor(Math.random() * candidates.length)];
        node = { gateway: { id: gw.id } };
        regionMark = {
          gatewayId: gw.id,
          countryCode: region.countryCode,
          region: region.name,
        };
      }
    }
    const ok = await selectNode(hop, node, regionMark);
    setApplying(false);
    if (ok) setDraft(null);
  };

  const clearFilters = () => {
    setQuery('');
    void selectExitClass('any');
  };

  // Clicking the active hop (e.g. Exit while already on Exit) also discards a
  // staged draft for that hop, not only switching to the other hop.
  const changeHop = (next: Hop) => {
    setDraft(null);
    setApplying(false);
    onHopChange(next);
  };

  const applyBar =
    draftNode && shownView ? (
      <ApplyBar
        hop={hop}
        draftNode={draftNode}
        draftView={shownView}
        draftRegion={draftRegion}
        list={list}
        reconnect={tunnelActive}
        busy={applying}
        onApply={() => void applyDraft()}
        onCancel={() => setDraft(null)}
      />
    ) : null;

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
              onClick={() => changeHop('entry')}
            >
              Entry
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={hop === 'exit'}
              className={hop === 'exit' ? 'active' : ''}
              onClick={() => changeHop('exit')}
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
          activeKey={activeKey}
          activeRegionKey={activeRegionKey}
          shownKey={shownKey}
          selectedCode={selectedCode}
          currentCode={activeView?.countryCode ?? null}
          selectedAuto={selectedAuto}
          selectedRandom={selectedRandom}
          pref={pref}
          filterActive={filterActive}
          loadingBlock={loadingBlock}
          showEmpty={showEmpty}
          onSelectCountry={handleSelectCountry}
          onSelectRegion={handleSelectRegion}
          onSelectGateway={handleSelectGateway}
          onClearFilters={clearFilters}
          onSelectAuto={pickAuto}
          onSelectRandom={pickRandom}
          applyBar={applyBar}
        />
      ) : (
        <LocationListView
          groups={groups}
          hop={hop}
          type={type}
          activeKey={activeKey}
          activeRegionKey={activeRegionKey}
          shownKey={shownKey}
          pref={pref}
          filterActive={filterActive}
          loadingBlock={loadingBlock}
          showEmpty={showEmpty}
          hasList={!!list}
          onSelectCountry={handleSelectCountry}
          onSelectRegion={handleSelectRegion}
          onSelectGateway={handleSelectGateway}
          onClearFilters={clearFilters}
          applyBar={applyBar}
        />
      )}
    </div>
  );
}
