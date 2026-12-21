import { useEffect, useMemo, useState, type CSSProperties } from 'react';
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
import { gatewayCentroid, type MapPoint } from '../lib/map';
import { WorldMap } from '../components/WorldMap';
import { Flag } from '../components/Flag';
import {
  AlertIcon,
  BoltIcon,
  CheckIcon,
  GlobeIcon,
  HomeIcon,
  InfoIcon,
  LayersIcon,
  PinIcon,
  SearchIcon,
  ServerIcon,
  XIcon,
} from '../components/Icons';

const DEFAULT_AUTO: SelectedNode = {
  auto: { exclude_user_country: true, exclude_entry_point_country: true },
};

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
        gw.asn
          ? `${gw.asn.name} (${gw.asn.asn}) — class is based on the ASN, not physical location`
          : 'ASN information is unavailable for this gateway'
      }
    >
      {label}
    </span>
  );
}

type CountryGroup = {
  country: GatewaysByCountry['country'];
  all: Gateway[];
  filtered: Gateway[];
  point: MapPoint | null;
};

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
  const [focusCountry, setFocusCountry] = useState<string | null>(null);
  const [sheetOpen, setSheetOpen] = useState(false);

  useEffect(() => {
    ensureGatewaysForMode(mode);
  }, [mode, ensureGatewaysForMode]);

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
          point: gatewayCentroid(c.gateways),
        };
      })
      .filter((g) => g.filtered.length > 0);
  }, [list, pref, query]);

  const activeCode = sheetOpen
    ? ((focusCountry && groups.some((g) => g.country.code === focusCountry)
        ? focusCountry
        : null) ??
      (view?.countryCode && groups.some((g) => g.country.code === view.countryCode)
        ? view.countryCode
        : null))
    : null;

  const panel = activeCode
    ? (groups.find((g) => g.country.code === activeCode) ?? null)
    : null;

  const totals = useMemo(
    () => classCounts(list?.flatMap((c) => c.gateways) ?? []),
    [list],
  );

  const selectedAuto = currentNode !== null && isAutoNode(currentNode);
  const selectedRandom = currentNode === 'random';
  const selectedCode = view?.countryCode ?? null;

  const closeSheet = () => {
    setSheetOpen(false);
    setFocusCountry(null);
  };

  const pickAuto = () => {
    closeSheet();
    const node = selectedAuto && currentNode ? currentNode : DEFAULT_AUTO;
    void selectNode(hop, node);
  };

  const pickRandom = () => {
    closeSheet();
    void selectNode(hop, 'random');
  };

  const pickCountry = (code: string) => {
    setFocusCountry(code);
    setSheetOpen(true);
    void selectNode(hop, { country: { code } });
  };

  const changeHop = (next: Hop) => {
    closeSheet();
    onHopChange(next);
  };

  const clearFilters = () => {
    setQuery('');
    void selectExitClass('any');
  };

  // Escape closes the country sheet.
  useEffect(() => {
    if (!panel) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setSheetOpen(false);
        setFocusCountry(null);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [panel]);

  const loadingBlock = loading && !list;

  return (
    <div className="page loc-page">
      <div className="page-head">
        <div>
          <h1 className="page-title">Locations</h1>
          <p className="page-sub">
            {isExit
              ? 'Choose where your traffic leaves the network. Click a country dot on the map.'
              : 'Choose where your encrypted connection enters the network. Click a country dot on the map.'}
          </p>
        </div>
        <div className="spacer" />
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

      <div className="loc-controls">
        <div className="search">
          <SearchIcon />
          <input
            className="input"
            placeholder="Search country, city, gateway or ASN"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Search gateways"
          />
        </div>

        <div className="row gap-8">
          <span className="muted" style={{ fontSize: 12.5 }}>
            Gateway class
          </span>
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
          <span
            className="muted row"
            title="Gateway class is derived from the operator's ASN (ipinfo), not from the physical location of the server. Gateways without ASN data show as Unknown."
            style={{ cursor: 'help' }}
          >
            <InfoIcon width={15} height={15} />
          </span>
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
            <div className="muted" style={{ marginTop: 3 }}>
              Classification is based on the gateway operator&apos;s ASN
              (ipinfo), not on the physical location of the server.
            </div>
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

      <div className="loc-map-wrap">
        <WorldMap className="loc-map">
          {groups.map(({ country, filtered, point }) => {
            if (!point) return null;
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
              11 + Math.min(10, Math.log2(filtered.length + 1) * 2.2),
            );
            const selected = selectedCode === country.code;
            const active = panel?.country.code === country.code;
            return (
              <button
                key={country.code}
                type="button"
                className={`loc-dot ${dotClass} ${selected ? 'selected' : ''} ${
                  active ? 'active' : ''
                }`}
                style={
                  {
                    left: `${point.left}%`,
                    top: `${point.top}%`,
                    '--dot-size': `${size}px`,
                  } as CSSProperties
                }
                aria-label={`${country.name}: ${filtered.length} ${
                  filtered.length === 1 ? 'gateway' : 'gateways'
                }`}
                onClick={() => pickCountry(country.code)}
              >
                <span className="loc-dot-pin" />
              </button>
            );
          })}
        </WorldMap>

        <div className="map-tools">
          <button
            type="button"
            className={`map-pill ${selectedAuto ? 'active' : ''}`}
            onClick={pickAuto}
            aria-pressed={selectedAuto}
            title="Let the service pick the fastest gateway"
          >
            <BoltIcon />
            Automatic
          </button>
          <button
            type="button"
            className={`map-pill ${selectedRandom ? 'active' : ''}`}
            onClick={pickRandom}
            aria-pressed={selectedRandom}
            title="Pick a random gateway for every connection"
          >
            <LayersIcon />
            Random
          </button>
        </div>

        {!loadingBlock && list && groups.length > 0 && (
          <div className="map-legend" aria-hidden="true">
            <span>
              <i className="legend-dot res" /> Residential
            </span>
            <span>
              <i className="legend-dot dc" /> Datacenter
            </span>
            <span className="legend-hint">Dot size = gateways</span>
          </div>
        )}

        {loadingBlock && (
          <div className="map-overlay">
            <div className="empty map-empty-card">
              <div className="spinner" />
              <span>Fetching gateways…</span>
            </div>
          </div>
        )}

        {!loadingBlock && list && groups.length === 0 && (
          <div className="map-overlay">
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
                onClick={clearFilters}
              >
                Show all gateways
              </button>
            </div>
          </div>
        )}
      </div>

      {panel && (
        <CountrySheet
          group={panel}
          hop={hop}
          type={type}
          view={view}
          onClose={closeSheet}
          onPickCountry={() => pickCountry(panel.country.code)}
          onPickRegion={(region) => void selectNode(hop, { region })}
          onPickGateway={(gw) =>
            void selectNode(hop, { gateway: { id: gw.id } })
          }
        />
      )}
    </div>
  );
}

function CountrySheet({
  group,
  hop,
  type,
  view,
  onClose,
  onPickCountry,
  onPickRegion,
  onPickGateway,
}: {
  group: CountryGroup;
  hop: Hop;
  type: Gateway['type'];
  view: ReturnType<typeof resolveNode> | null;
  onClose: () => void;
  onPickCountry: () => void;
  onPickRegion: (region: string) => void;
  onPickGateway: (gw: Gateway) => void;
}) {
  const { country, all, filtered } = group;
  const isExit = hop === 'exit';
  const countrySelected =
    view?.kind === 'country' && view.countryCode === country.code;

  // group filtered gateways by region name
  const regions = new Map<string, Gateway[]>();
  for (const gw of filtered) {
    const key = gw.location.region || gw.location.city || 'Other';
    const arr = regions.get(key);
    if (arr) arr.push(gw);
    else regions.set(key, [gw]);
  }
  const regionNames = [...regions.keys()].sort((a, b) => a.localeCompare(b));

  const counts = classCounts(filtered);

  return (
    <div
      className="country-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="country-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby="country-sheet-title"
      >
        <div className="panel-head">
          <Flag
            code={country.code}
            alt=""
            variant="flag"
            className="flag"
          />
          <div>
            <div className="panel-title" id="country-sheet-title">
              {country.name}
            </div>
            <div className="panel-sub">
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
            </div>
          </div>
          <div className="panel-actions">
            <button
              type="button"
              className={`btn sm ${countrySelected ? '' : 'primary'}`}
              onClick={onPickCountry}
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
          {regionNames.map((name) => {
            const gws = regions.get(name) ?? [];
            const regionSelected =
              view?.kind === 'region' && view.title === name;
            return (
              <div className="region-block" key={name}>
                <div className="region-head">
                  <span>{name}</span>
                  <span className="badge neutral">{gws.length}</span>
                  <div className="spacer" />
                  <button
                    type="button"
                    className={`btn sm ${regionSelected ? '' : 'ghost'}`}
                    onClick={() => onPickRegion(name)}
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
                                {Math.round(gw.wgPerformance.uptime24h * 100)}%
                                up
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
                        onClick={() => onPickGateway(gw)}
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
        </div>
      </div>
    </div>
  );
}
