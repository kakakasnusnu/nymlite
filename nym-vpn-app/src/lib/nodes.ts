import type {
  Gateway,
  GatewayType,
  GatewaysByCountry,
  SelectedNode,
  VpnMode,
  VpndConfig,
} from '../types/tauri';

export type NodeClass = 'residential' | 'datacenter' | 'unknown';
export type ClassFilter = 'any' | 'residential' | 'datacenter';

export const CLASS_LABEL: Record<NodeClass, string> = {
  residential: 'Residential',
  datacenter: 'Datacenter',
  unknown: 'Unknown',
};

/**
 * Classification is derived from the gateway's ASN (ipinfo), not from the
 * physical location of the machine. "other" covers hosting / datacenter ASNs.
 */
export function gatewayClass(gw: Pick<Gateway, 'asn'>): NodeClass {
  if (!gw.asn) return 'unknown';
  return gw.asn.type === 'residential' ? 'residential' : 'datacenter';
}

export function matchesFilter(cls: NodeClass, filter: ClassFilter): boolean {
  if (filter === 'any') return true;
  return cls === filter;
}

export function gatewayTypesForMode(mode: VpnMode): GatewayType[] {
  return mode === 'mixnet' ? ['mx-entry', 'mx-exit'] : ['wg'];
}

export function typeForHop(mode: VpnMode, hop: 'entry' | 'exit'): GatewayType {
  if (mode === 'wg') return 'wg';
  return hop === 'entry' ? 'mx-entry' : 'mx-exit';
}

export function isPinnedGateway(
  node: SelectedNode,
): node is { gateway: { id: string } } {
  return typeof node === 'object' && node !== null && 'gateway' in node;
}

export function isGatewayNode(
  node: SelectedNode,
): node is { gateway: { id: string } } {
  return isPinnedGateway(node);
}

export function isAutoNode(
  node: SelectedNode,
): node is {
  auto: { exclude_user_country: boolean; exclude_entry_point_country: boolean };
} {
  return typeof node === 'object' && node !== null && 'auto' in node;
}

export function isRandomNode(node: SelectedNode): node is 'random' {
  return node === 'random';
}

export function isCountryNode(
  node: SelectedNode,
): node is { country: { code: string } } {
  return typeof node === 'object' && node !== null && 'country' in node;
}

export function isRegionNode(
  node: SelectedNode,
): node is { region: string } {
  return typeof node === 'object' && node !== null && 'region' in node;
}

/** Class filter currently enforced by the daemon flags. */
export function daemonClassFromConfig(
  config: Pick<VpndConfig, 'residentialExit' | 'datacenterExit'> | null,
): ClassFilter {
  if (!config) return 'any';
  if (config.residentialExit) return 'residential';
  if (config.datacenterExit) return 'datacenter';
  return 'any';
}

/** Flatten all gateways of a given type from the country-grouped lists. */
export function flattenGateways(
  countries: GatewaysByCountry[] | undefined,
): Gateway[] {
  if (!countries) return [];
  return countries.flatMap((c) => c.gateways);
}

export function findCountry(
  countries: GatewaysByCountry[] | undefined,
  code: string,
): GatewaysByCountry | undefined {
  return countries?.find((c) => c.country.code === code);
}

export function findGateway(
  countries: GatewaysByCountry[] | undefined,
  id: string,
): Gateway | undefined {
  return flattenGateways(countries).find((g) => g.id === id);
}

export type NodeView = {
  kind: 'auto' | 'random' | 'country' | 'region' | 'gateway';
  title: string;
  detail: string;
  countryCode?: string;
  gateway?: Gateway;
};

/**
 * Resolve a `SelectedNode` to display strings. `countries` should be the
 * gateway list that matches the hop and the active VPN mode.
 */
export function resolveNode(
  node: SelectedNode,
  countries: GatewaysByCountry[] | undefined,
): NodeView {
  if (isAutoNode(node)) {
    const { exclude_user_country, exclude_entry_point_country } = node.auto;
    let detail = 'Fastest available gateway';
    if (exclude_user_country && exclude_entry_point_country) {
      detail = 'Outside your country and entry country';
    } else if (exclude_user_country) {
      detail = 'Outside your country';
    } else if (exclude_entry_point_country) {
      detail = 'Outside the entry country';
    }
    return { kind: 'auto', title: 'Automatic', detail };
  }

  if (isRandomNode(node)) {
    return { kind: 'random', title: 'Random', detail: 'Random gateway' };
  }

  if (isCountryNode(node)) {
    const code = node.country.code;
    const group = findCountry(countries, code);
    if (group) {
      return {
        kind: 'country',
        title: group.country.name,
        detail: `${group.gateways.length} ${group.gateways.length === 1 ? 'gateway' : 'gateways'}`,
        countryCode: code,
      };
    }
    return {
      kind: 'country',
      title: code.toUpperCase(),
      detail: 'Country',
      countryCode: code,
    };
  }

  if (isRegionNode(node)) {
    const all = flattenGateways(countries);
    // The daemon resolves region selections inside the US only.
    const gw =
      all.find(
        (g) => g.country.code === 'US' && g.location.region === node.region,
      ) ?? all.find((g) => g.location.region === node.region);
    if (gw) {
      return {
        kind: 'region',
        title: node.region,
        detail: `${gw.country.name} · ${gw.location.city}`,
        countryCode: gw.country.code,
        gateway: gw,
      };
    }
    return { kind: 'region', title: node.region, detail: 'Region' };
  }

  // pinned gateway
  const id = node.gateway.id;
  const gw = findGateway(countries, id);
  if (gw) {
    return {
      kind: 'gateway',
      title: gw.name,
      detail: `${gw.location.city}, ${gw.country.name}`,
      countryCode: gw.country.code,
      gateway: gw,
    };
  }
  return {
    kind: 'gateway',
    title: id.slice(0, 10) + '…',
    detail: 'Pinned gateway',
  };
}

export function classCounts(gateways: Gateway[]): Record<NodeClass, number> {
  const counts: Record<NodeClass, number> = {
    residential: 0,
    datacenter: 0,
    unknown: 0,
  };
  for (const gw of gateways) counts[gatewayClass(gw)] += 1;
  return counts;
}

export function formatRelativeTime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h}h ${String(m).padStart(2, '0')}m`;
  if (m > 0) return `${m}m ${String(sec).padStart(2, '0')}s`;
  return `${sec}s`;
}
