import { useEffect, useState } from 'react';
import type {
  Gateway,
  GatewaysByCountry,
  Hop,
  RecentGateways,
  SelectedNode,
  TTunnelState,
} from '../types/tauri';
import { useApp } from '../store/app';
import { ipc } from '../lib/ipc';
import { describeTunnelError } from '../lib/errors';
import {
  findCountry,
  findGateway,
  gatewayClass,
  isGatewayNode,
  resolveNode,
  type NodeView,
} from '../lib/nodes';
import {
  gatewayCentroidPx,
  gatewayPx,
  toViewPercent,
  viewForPoints,
  type MapPx,
  type MapPoint,
} from '../lib/map';
import { WorldMap } from '../components/WorldMap';
import { Flag } from '../components/Flag';
import {
  AlertIcon,
  ChevronRightIcon,
  ClockIcon,
  GlobeIcon,
} from '../components/Icons';

type Kind =
  | 'disconnected'
  | 'connected'
  | 'connecting'
  | 'disconnecting'
  | 'error'
  | 'offline';

function statusOf(t: TTunnelState): Kind {
  if (typeof t === 'string') return 'disconnected';
  if ('connected' in t) return 'connected';
  if ('connecting' in t) return 'connecting';
  if ('disconnecting' in t) return 'disconnecting';
  if ('error' in t) return 'error';
  return 'offline';
}

// The daemon serializes OffsetDateTime as Unix seconds; the browser mock uses
// milliseconds. Normalize both to milliseconds for the session timer.
function connectedAtMs(connectedAt: bigint): number {
  const n = Number(connectedAt);
  return n < 1e12 ? n * 1000 : n;
}

function formatDuration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  const mm = String(m).padStart(2, '0');
  const ss = String(sec).padStart(2, '0');
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}
function progressLabel(progress: string | undefined): string {
  switch (progress) {
    case 'resolving-api-addresses':
      return 'Resolving network addresses…';
    case 'awaiting-account-readiness':
      return 'Checking your account…';
    case 'awaiting-credentials-availability':
      return 'Fetching connection credentials…';
    case 'refreshing-gateways':
      return 'Refreshing gateway list…';
    case 'selecting-gateways':
      return 'Selecting gateways…';
    case 'registering-with-gateways':
      return 'Registering with gateways…';
    case 'connecting-tunnel':
      return 'Establishing the tunnel…';
    default:
      return 'Setting up a secure route…';
  }
}

export function useNow(intervalMs = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(id);
  }, [intervalMs]);
  return now;
}

type RouteDisplay = {
  code?: string;
  title: string;
  detail: string;
};

/** Prefer the actual gateway (when connected/connecting) over the selection. */
function describeRoute(
  view: NodeView | null,
  actual: Gateway | undefined,
): RouteDisplay {
  if (!view) return { title: 'Loading…', detail: '' };
  if (actual) {
    return {
      code: actual.country.code,
      title: `${actual.country.name}, ${actual.location.city}`,
      detail: actual.name,
    };
  }
  return { code: view.countryCode, title: view.title, detail: view.detail };
}

type RouteMarker = {
  hop: Hop;
  px: MapPx;
  code?: string;
  name: string;
  ghost: boolean;
};

function gatewayMarker(hop: Hop, gw: Gateway, ghost: boolean): RouteMarker {
  return {
    hop,
    px: gatewayPx(gw),
    code: gw.country.code,
    name: gw.country.name,
    ghost,
  };
}

/**
 * Where to put the entry/exit marker on the map:
 * 1. the actual gateway selected by the daemon (connected or connecting),
 * 2. the configured country / region / pinned gateway,
 * 3. for Automatic/Random, the last used gateway (ghost marker).
 */
function resolveMarker(
  hop: Hop,
  node: SelectedNode,
  countries: GatewaysByCountry[] | undefined,
  actual: Gateway | undefined,
  recent: Gateway | undefined,
): RouteMarker | null {
  if (actual) return gatewayMarker(hop, actual, false);

  const view = resolveNode(node, countries);
  if ((view.kind === 'gateway' || view.kind === 'region') && view.gateway) {
    return gatewayMarker(hop, view.gateway, false);
  }
  if (view.kind === 'country' && view.countryCode) {
    const group = findCountry(countries, view.countryCode);
    const px = group ? gatewayCentroidPx(group.gateways) : null;
    if (px) {
      return {
        hop,
        px,
        code: view.countryCode,
        name: view.title,
        ghost: false,
      };
    }
  }
  if ((view.kind === 'auto' || view.kind === 'random') && recent) {
    return gatewayMarker(hop, recent, true);
  }
  return null;
}

function RouteMarkerButton({
  marker,
  point,
  onEdit,
}: {
  marker: RouteMarker;
  point: MapPoint;
  onEdit: (hop: Hop) => void;
}) {
  const label = marker.hop === 'entry' ? 'Entry' : 'Exit';
  return (
    <button
      type="button"
      className={`map-marker ${marker.hop} ${marker.ghost ? 'ghost' : ''}`}
      style={{ left: `${point.left}%`, top: `${point.top}%` }}
      onClick={() => onEdit(marker.hop)}
      title={`Change ${marker.hop} gateway${
        marker.ghost ? ' (last used gateway, automatic selection)' : ''
      }`}
      aria-label={`Change ${label.toLowerCase()} gateway${
        marker.code ? ` (${marker.code.toUpperCase()})` : ''
      }`}
    >
      <span className="marker-pin" />
    </button>
  );
}

function RouteArc({
  from,
  to,
  live,
}: {
  from: MapPoint;
  to: MapPoint;
  live: boolean;
}) {
  const x1 = from.left;
  const y1 = from.top;
  const x2 = to.left;
  const y2 = to.top;
  const cx = (x1 + x2) / 2;
  const lift = Math.max(
    5,
    Math.min(20, Math.abs(x2 - x1) * 0.22 + Math.abs(y2 - y1) * 0.2),
  );
  const cy = Math.max(2, Math.min(y1, y2) - lift);
  const d = `M ${x1} ${y1} Q ${cx} ${cy} ${x2} ${y2}`;
  return (
    <svg
      className="map-route"
      viewBox="0 0 100 100"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <defs>
        <linearGradient
          id="route-grad"
          gradientUnits="userSpaceOnUse"
          x1={x1}
          y1={y1}
          x2={x2}
          y2={y2}
        >
          <stop offset="0%" stopColor="#14e76f" />
          <stop offset="100%" stopColor="#a78bfa" />
        </linearGradient>
      </defs>
      <path
        d={d}
        className={`route-arc ${live ? 'live' : ''}`}
        stroke="url(#route-grad)"
      />
    </svg>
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
  return <span className={`badge ${cls}`}>{label}</span>;
}

export function ConnectScreen({
  onEditNode,
}: {
  onEditNode: (hop: Hop) => void;
}) {
  const now = useNow(1000);
  const config = useApp((s) => s.config);
  const tunnel = useApp((s) => s.tunnel);
  const tunnelError = useApp((s) => s.tunnelError);
  const busyConnect = useApp((s) => s.busyConnect);
  const exitClassPref = useApp((s) => s.exitClassPref);
  const connect = useApp((s) => s.connect);
  const disconnect = useApp((s) => s.disconnect);
  const setMode = useApp((s) => s.setMode);
  const ensureGatewaysForMode = useApp((s) => s.ensureGatewaysForMode);

  const mode = config?.vpnMode ?? 'wg';
  const kind = statusOf(tunnel);

  const showError =
    kind === 'error' && typeof tunnel === 'object' && 'error' in tunnel
      ? describeTunnelError(tunnel.error)
      : tunnelError;

  const connecting =
    kind === 'connecting' &&
    typeof tunnel === 'object' &&
    'connecting' in tunnel
      ? tunnel.connecting
      : null;

  const connected =
    kind === 'connected' && typeof tunnel === 'object' && 'connected' in tunnel
      ? tunnel.connected
      : null;

  const entryType = mode === 'mixnet' ? 'mx-entry' : 'wg';
  const exitType = mode === 'mixnet' ? 'mx-exit' : 'wg';
  const entryCountries = useApp((s) => s.gateways[entryType]);
  const exitCountries = useApp((s) => s.gateways[exitType]);

  useEffect(() => {
    ensureGatewaysForMode(mode);
  }, [mode, ensureGatewaysForMode]);

  const [recent, setRecent] = useState<RecentGateways | null>(null);
  useEffect(() => {
    let alive = true;
    setRecent(null);
    ipc
      .getRecentGateways(mode)
      .then((r) => {
        if (alive) setRecent(r);
      })
      .catch(() => {
        // recents are a nice-to-have for the map preview
      });
    return () => {
      alive = false;
    };
  }, [mode]);

  if (!config) {
    return null;
  }

  const onPower = () => {
    if (busyConnect) return;
    if (kind === 'connected' || kind === 'connecting') {
      void disconnect();
    } else if (
      kind === 'disconnected' ||
      kind === 'error' ||
      kind === 'offline'
    ) {
      void connect();
    }
  };

  const powerLabel =
    kind === 'connected'
      ? 'Connected'
      : kind === 'connecting'
        ? 'Connecting…'
        : kind === 'disconnecting'
          ? 'Disconnecting…'
          : kind === 'error'
            ? 'Connection failed'
            : kind === 'offline'
              ? 'You are offline'
              : 'Disconnected';

  const powerSub =
    kind === 'connected'
      ? mode === 'mixnet'
        ? 'Protected by the Nym mixnet'
        : 'Protected by WireGuard'
      : kind === 'connecting'
        ? progressLabel(connecting?.progress)
        : kind === 'disconnecting'
          ? 'Closing the tunnel'
          : kind === 'offline'
            ? 'Waiting for the network to come back'
            : 'Your traffic is not protected';

  const kindDot =
    kind === 'connected'
      ? 'ok'
      : kind === 'connecting' || kind === 'disconnecting'
        ? 'warn pulse'
        : kind === 'error'
          ? 'err'
          : kind === 'offline'
            ? 'warn'
            : '';

  const liveIds = connected ?? connecting;
  const entryActual = liveIds?.entryGwId
    ? findGateway(entryCountries, liveIds.entryGwId)
    : undefined;
  const exitActual = liveIds?.exitGwId
    ? findGateway(exitCountries, liveIds.exitGwId)
    : undefined;

  const entryView = resolveNode(config.entryNode, entryCountries);
  const exitView = resolveNode(config.exitNode, exitCountries);
  const entryDisplay = describeRoute(entryView, entryActual);
  const exitDisplay = describeRoute(exitView, exitActual);

  const entryIsPinned = isGatewayNode(config.entryNode);
  const exitIsExplicit = exitView.kind === 'gateway';
  const exitClassApplied =
    exitClassPref !== 'any' &&
    (exitView.kind === 'auto' ||
      exitView.kind === 'country' ||
      exitView.kind === 'region');

  const entryMarker = resolveMarker(
    'entry',
    config.entryNode,
    entryCountries,
    entryActual,
    recent?.entry?.[0],
  );
  const exitMarker = resolveMarker(
    'exit',
    config.exitNode,
    exitCountries,
    exitActual,
    recent?.exit?.[0],
  );

  // Zoom the map onto the entry location (and the exit when both are known).
  const markerPoints: MapPx[] = [];
  if (entryMarker) markerPoints.push(entryMarker.px);
  if (exitMarker) markerPoints.push(exitMarker.px);
  const mapView = viewForPoints(markerPoints);
  const entryBase = entryMarker
    ? toViewPercent(entryMarker.px, mapView)
    : null;
  const exitBase = exitMarker ? toViewPercent(exitMarker.px, mapView) : null;

  // If entry and exit share (almost) the same point, nudge them apart so both
  // dots stay readable and clickable.
  const overlap =
    entryBase !== null &&
    exitBase !== null &&
    Math.abs(entryBase.left - exitBase.left) < 2 &&
    Math.abs(entryBase.top - exitBase.top) < 2;
  const entryPoint = entryBase
    ? overlap
      ? { ...entryBase, left: Math.max(1, entryBase.left - 1.8) }
      : entryBase
    : null;
  const exitPoint = exitBase
    ? overlap
      ? { ...exitBase, left: Math.min(99, exitBase.left + 1.8) }
      : exitBase
    : null;

  const data = connected?.data;
  let exitEndpoint: string | null = null;
  if (data) {
    if ('exit' in data && data.exit && 'endpoint' in data.exit) {
      exitEndpoint = data.exit.endpoint;
    } else if ('exitIp' in data && data.exitIp) {
      exitEndpoint = data.exitIp;
    }
  }

  const subText =
    kind === 'connected' && exitEndpoint
      ? `${powerSub} · Exit IP ${exitEndpoint}`
      : powerSub;

  const stop = kind === 'connected' || kind === 'connecting' || kind === 'disconnecting';
  const actionLabel = busyConnect
    ? stop
      ? 'Disconnecting…'
      : 'Connecting…'
    : kind === 'connected' || kind === 'connecting'
      ? 'Disconnect'
      : kind === 'disconnecting'
        ? 'Disconnecting…'
        : 'Connect';

  return (
    <div className="connect-page">
      <div className="connect-stage">
        <WorldMap className="connect-map" view={mapView}>
          {entryPoint && exitPoint && (
            <RouteArc from={entryPoint} to={exitPoint} live={kind === 'connected'} />
          )}
          {entryMarker && entryPoint && (
            <RouteMarkerButton
              marker={entryMarker}
              point={entryPoint}
              onEdit={onEditNode}
            />
          )}
          {exitMarker && exitPoint && (
            <RouteMarkerButton
              marker={exitMarker}
              point={exitPoint}
              onEdit={onEditNode}
            />
          )}
        </WorldMap>
        {!entryPoint && !exitPoint && (
          <div className="connect-map-hint">
            Pick an entry and exit location — or connect and the map will show
            the route chosen for you.
          </div>
        )}
      </div>

      <div className="connect-dock">
        <div className="connect-card">
          <div className="connect-head" aria-live="polite">
            <span className={`dot ${kindDot}`} />
            <span className="connect-state">{powerLabel}</span>
            {connected && (
              <span className="connect-timer mono">
                <ClockIcon />
                {formatDuration(now - connectedAtMs(connected.connectedAt))}
              </span>
            )}
          </div>
          <div className={`connect-sub ${kind === 'connected' ? 'accent' : ''}`}>
            {subText}
          </div>

          {showError && (
            <div className="banner danger connect-error" role="alert">
              <AlertIcon />
              <div>
                <strong>Could not establish the tunnel.</strong>
                <div>{showError}</div>
              </div>
            </div>
          )}

          <div className="route-switch">
            <button
              type="button"
              className="route-side entry"
              onClick={() => onEditNode('entry')}
              aria-label="Change entry gateway"
            >
              <span className="route-kicker">
                <span className="hop-dot entry" />
                Entry
                <span className="route-edit">
                  Change
                  <ChevronRightIcon />
                </span>
              </span>
              <span className="route-main">
                {entryDisplay.code ? (
                  <Flag code={entryDisplay.code} alt="" className="route-flag" />
                ) : (
                  <GlobeIcon className="route-globe" />
                )}
                <span className="truncate">{entryDisplay.title}</span>
              </span>
              <span className="route-meta">
                <span className="truncate">{entryDisplay.detail}</span>
                {entryIsPinned && <span className="badge neutral">Pinned</span>}
              </span>
            </button>

            <div className="route-join" aria-hidden="true">
              <ChevronRightIcon />
            </div>

            <button
              type="button"
              className="route-side exit"
              onClick={() => onEditNode('exit')}
              aria-label="Change exit gateway"
            >
              <span className="route-kicker">
                <span className="hop-dot exit" />
                Exit
                <span className="route-edit">
                  Change
                  <ChevronRightIcon />
                </span>
              </span>
              <span className="route-main">
                {exitDisplay.code ? (
                  <Flag code={exitDisplay.code} alt="" className="route-flag" />
                ) : (
                  <GlobeIcon className="route-globe" />
                )}
                <span className="truncate">{exitDisplay.title}</span>
              </span>
              <span className="route-meta">
                <span className="truncate">{exitDisplay.detail}</span>
                {exitIsExplicit && exitView.gateway && (
                  <ClassBadge gw={exitView.gateway} />
                )}
                {exitIsExplicit && (
                  <span className="badge neutral">Pinned</span>
                )}
                {!exitIsExplicit && exitClassApplied && (
                  <span className={`badge ${exitClassPref}`}>
                    {exitClassPref === 'residential'
                      ? 'Residential only'
                      : 'Datacenter only'}
                  </span>
                )}
              </span>
            </button>
          </div>

          <button
            type="button"
            className={`connect-action ${stop ? 'stop' : 'start'}`}
            disabled={busyConnect || kind === 'disconnecting'}
            onClick={onPower}
            aria-label={
              kind === 'connected' || kind === 'connecting'
                ? 'Disconnect'
                : 'Connect'
            }
          >
            {busyConnect && <span className="spinner" />}
            {actionLabel}
          </button>

          <div className="connect-mode">
            <div className="segmented" role="radiogroup" aria-label="VPN mode">
              <button
                type="button"
                role="radio"
                aria-checked={mode === 'wg'}
                className={mode === 'wg' ? 'active' : ''}
                onClick={() => void setMode('wg')}
              >
                WireGuard
              </button>
              <button
                type="button"
                role="radio"
                aria-checked={mode === 'mixnet'}
                className={mode === 'mixnet' ? 'active' : ''}
                onClick={() => void setMode('mixnet')}
              >
                Mixnet
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
