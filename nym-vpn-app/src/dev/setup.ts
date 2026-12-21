// Browser-development mock of the Tauri IPC bridge and nym-vpnd.
// Activated only for `npm run dev:browser` (?mode=mixnet, ?onboard=1 supported).

import { mockIPC } from '@tauri-apps/api/mocks';
import { emitLocal } from '../lib/bus';
import type {
  Asn,
  Gateway,
  GatewayType,
  GatewaysByCountry,
  SelectedNode,
  TAccountState,
  TAccountSummary,
  TTunnelState,
  TunnelStateEvent,
  VpnMode,
  VpndConfig,
  VpndStatus,
} from '../types/tauri';

const params = new URLSearchParams(window.location.search);
const initialMode: VpnMode =
  params.get('mode') === 'mixnet' ? 'mixnet' : 'wg';

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

// ── mock gateway directory ────────────────────────────────────────────────

const DC_ASNS: [string, string][] = [
  ['AS24940', 'Hetzner Online'],
  ['AS14061', 'DigitalOcean'],
  ['AS63949', 'Akamai Connected Cloud'],
  ['AS16276', 'OVH SAS'],
  ['AS16509', 'Amazon.com'],
  ['AS13335', 'Cloudflare'],
  ['AS60781', 'LeaseWeb'],
];

const RES_ASNS: [string, string][] = [
  ['AS6830', 'Liberty Global'],
  ['AS3320', 'Deutsche Telekom'],
  ['AS7922', 'Comcast Cable'],
  ['AS4713', 'NTT Communications'],
  ['AS12322', 'Free SAS'],
  ['AS20115', 'Charter Communications'],
  ['AS2856', 'British Telecom'],
];

type CityDef = {
  city: string;
  region: string;
  lat: number;
  lon: number;
  dc: number;
  res: number;
};
type CountryDef = {
  code: string;
  name: string;
  cities: CityDef[];
};

const COUNTRIES: CountryDef[] = [
  {
    code: 'nl',
    name: 'Netherlands',
    cities: [
      {
        city: 'Amsterdam',
        region: 'North Holland',
        lat: 52.37,
        lon: 4.9,
        dc: 8,
        res: 2,
      },
    ],
  },
  {
    code: 'de',
    name: 'Germany',
    cities: [
      {
        city: 'Frankfurt',
        region: 'Hesse',
        lat: 50.11,
        lon: 8.68,
        dc: 7,
        res: 1,
      },
      {
        city: 'Berlin',
        region: 'Berlin',
        lat: 52.52,
        lon: 13.4,
        dc: 3,
        res: 1,
      },
    ],
  },
  {
    code: 'us',
    name: 'United States',
    cities: [
      {
        city: 'New York',
        region: 'New York',
        lat: 40.71,
        lon: -74.01,
        dc: 8,
        res: 2,
      },
      {
        city: 'Los Angeles',
        region: 'California',
        lat: 34.05,
        lon: -118.24,
        dc: 6,
        res: 2,
      },
      {
        city: 'Chicago',
        region: 'Illinois',
        lat: 41.88,
        lon: -87.63,
        dc: 4,
        res: 1,
      },
      {
        city: 'Seattle',
        region: 'Washington',
        lat: 47.61,
        lon: -122.33,
        dc: 3,
        res: 1,
      },
    ],
  },
  {
    code: 'gb',
    name: 'United Kingdom',
    cities: [
      {
        city: 'London',
        region: 'England',
        lat: 51.51,
        lon: -0.13,
        dc: 6,
        res: 2,
      },
    ],
  },
  {
    code: 'jp',
    name: 'Japan',
    cities: [
      {
        city: 'Tokyo',
        region: 'Tokyo',
        lat: 35.68,
        lon: 139.69,
        dc: 5,
        res: 1,
      },
    ],
  },
  {
    code: 'se',
    name: 'Sweden',
    cities: [
      {
        city: 'Stockholm',
        region: 'Stockholm',
        lat: 59.33,
        lon: 18.07,
        dc: 4,
        res: 1,
      },
    ],
  },
  {
    code: 'ch',
    name: 'Switzerland',
    cities: [
      {
        city: 'Zurich',
        region: 'Zurich',
        lat: 47.38,
        lon: 8.54,
        dc: 3,
        res: 1,
      },
    ],
  },
  {
    code: 'fr',
    name: 'France',
    cities: [
      {
        city: 'Paris',
        region: 'Ile-de-France',
        lat: 48.86,
        lon: 2.35,
        dc: 4,
        res: 1,
      },
    ],
  },
  {
    code: 'ca',
    name: 'Canada',
    cities: [
      {
        city: 'Toronto',
        region: 'Ontario',
        lat: 43.65,
        lon: -79.38,
        dc: 4,
        res: 1,
      },
    ],
  },
  {
    code: 'au',
    name: 'Australia',
    cities: [
      {
        city: 'Sydney',
        region: 'New South Wales',
        lat: -33.87,
        lon: 151.21,
        dc: 3,
        res: 1,
      },
    ],
  },
  {
    code: 'br',
    name: 'Brazil',
    cities: [
      {
        city: 'Sao Paulo',
        region: 'Sao Paulo',
        lat: -23.55,
        lon: -46.63,
        dc: 4,
        res: 1,
      },
    ],
  },
  {
    code: 'sg',
    name: 'Singapore',
    cities: [
      {
        city: 'Singapore',
        region: 'Central',
        lat: 1.35,
        lon: 103.82,
        dc: 3,
        res: 1,
      },
    ],
  },
  {
    code: 'za',
    name: 'South Africa',
    cities: [
      {
        city: 'Johannesburg',
        region: 'Gauteng',
        lat: -26.2,
        lon: 28.05,
        dc: 2,
        res: 1,
      },
    ],
  },
  {
    code: 'in',
    name: 'India',
    cities: [
      {
        city: 'Mumbai',
        region: 'Maharashtra',
        lat: 19.08,
        lon: 72.88,
        dc: 4,
        res: 1,
      },
    ],
  },
];

const SCORES = ['high', 'medium', 'low'] as const;

function slug(s: string): string {
  return s.toLowerCase().replace(/[^a-z0-9]+/g, '-');
}

function makeGateway(
  type: GatewayType,
  c: CountryDef,
  city: CityDef,
  kind: 'dc' | 'res',
  index: number,
): Gateway {
  const asns = kind === 'dc' ? DC_ASNS : RES_ASNS;
  const [asnCode, asnName] = asns[index % asns.length];
  const asn: Asn = {
    asn: asnCode,
    name: asnName,
    type: kind === 'res' ? 'residential' : 'other',
  };
  const score = SCORES[index % SCORES.length];
  const load = SCORES[(index + 1) % SCORES.length];
  const id = `${type}-${c.code}-${slug(city.city)}-${kind}-${index + 1}`;
  const label = kind === 'dc' ? 'DC' : 'Residential';
  return {
    id,
    type,
    name: `${city.city} ${label} ${String(index + 1).padStart(2, '0')}`,
    country: { code: c.code, name: c.name },
    location: {
      latitude: city.lat,
      longitude: city.lon,
      city: city.city,
      region: city.region,
    },
    description: null,
    asn,
    mxScore: type === 'wg' ? 'high' : score,
    wgScore: score,
    wgPerformance: {
      score,
      load,
      lastUpdatedUtc: new Date().toISOString(),
      uptime24h: 0.94 + ((index * 7) % 60) / 1000,
    },
    exitIpv4: null,
    exitIpv6: null,
    buildVersion: 'mock',
    quic: true,
    nodeFamilyName: null,
  };
}

function buildGateways(type: GatewayType): GatewaysByCountry[] {
  const scale = (n: number, res: boolean) => {
    if (type === 'wg') return n;
    const max = res ? 1 : 2;
    return Math.min(n, max);
  };
  return COUNTRIES.map((c) => {
    const gateways: Gateway[] = [];
    for (const city of c.cities) {
      const dc = scale(city.dc, false);
      const res = scale(city.res, true);
      for (let i = 0; i < dc; i++) gateways.push(makeGateway(type, c, city, 'dc', i));
      for (let i = 0; i < res; i++) gateways.push(makeGateway(type, c, city, 'res', i));
    }
    return {
      country: { code: c.code, name: c.name },
      regions: [],
      gateways,
      type,
      quic: true,
    };
  });
}

const GATEWAYS: Record<GatewayType, GatewaysByCountry[]> = {
  wg: buildGateways('wg'),
  'mx-entry': buildGateways('mx-entry'),
  'mx-exit': buildGateways('mx-exit'),
};

// ── mock daemon state ─────────────────────────────────────────────────────

let config: VpndConfig = {
  entryNode: {
    auto: { exclude_user_country: true, exclude_entry_point_country: true },
  },
  exitNode: {
    auto: { exclude_user_country: true, exclude_entry_point_country: true },
  },
  customDns: null,
  enableCustomDns: false,
  allowLan: false,
  enableAdBlocking: false,
  enableConflictDetection: true,
  disableIpv6: false,
  vpnMode: initialMode,
  bridgeMode: 'off',
  netstack: false,
  frontingMode: 'off',
  transportPreference: null,
  minGatewayVpnPerformance: null,
  residentialExit: false,
  datacenterExit: false,
  mixnetTraffic: {
    poissonParameterForLoopCoverStream: null,
    averagePacketDelay: null,
    messageSendingAverageDelay: null,
    disablePoissonRate: false,
    disableBackgroundCoverTraffic: false,
    minMixnodePerformance: null,
    minGatewayMixnetPerformance: null,
  },
  mixnetTrafficDefaults: {
    mixingDelay: { minValue: 0, maxValue: 0, defaultValue: 0 },
    disablePoissonRate: false,
    defaultBackgroundTraffic: { value: 0, multiplier: 'x' },
    defaultContinuousTraffic: { value: 0, throughput: 'kbps' },
    allBackgroundTraffic: [],
    allContinuousTraffic: [],
  },
  splitTunnel: { enabled: false, apps: [] },
  geoExclusion: {
    enabled: false,
    listenPort: 0,
    excludedCountries: [],
  },
  gatewaySelectionAlgorithmConfig: { enableGeoLocation: false },
  gatewayIndependenceNotifications: true,
};

let tunnel: TTunnelState = 'disconnected';
let accountStored = params.get('onboard') !== '1';
let accountState: TAccountState = accountStored ? 'ready' : 'logged-out';
let favorExit = params.get('pinned') === '1';

const daemonOk: VpndStatus = {
  ok: {
    version: '2026.18.1',
    network: 'mainnet',
    gitCommit: 'mock000',
  },
};

function emitTunnel() {
  emitLocal('tunnel-state', {
    state: tunnel,
    error: null,
  } satisfies TunnelStateEvent);
}

function emitConfig() {
  emitLocal('vpn-config', { ...config });
}

function firstGatewayFor(countries: GatewaysByCountry[]): Gateway {
  return countries[0].gateways[0];
}

function connectNow() {
  const mode = config.vpnMode;
  const entryList = GATEWAYS[mode === 'wg' ? 'wg' : 'mx-entry'];
  const exitList = GATEWAYS[mode === 'wg' ? 'wg' : 'mx-exit'];
  const entry = firstGatewayFor(entryList);
  const exit = firstGatewayFor(exitList);

  const progress = [
    'resolving-api-addresses',
    'awaiting-account-readiness',
    'refreshing-gateways',
    'selecting-gateways',
    'connecting-tunnel',
  ] as const;

  const finish = () => {
    tunnel = {
      connected: {
        entryGwId: entry.id,
        exitGwId: exit.id,
        connectedAt: BigInt(Math.floor(Date.now() / 1000)),
        data:
          mode === 'mixnet'
            ? {
                nymAddress: {
                  nymAddress: 'n1mocknymaddress0000000000000000',
                  gatewayId: entry.id,
                },
                exitIpr: {
                  nymAddress: 'n1mockexitipr0000000000000000',
                  gatewayId: exit.id,
                },
                ipv4: '198.51.100.24',
                ipv6: null,
                entryIp: '203.0.113.10',
                exitIp: '198.51.100.24',
              }
            : {
                entryBridgeAddr: null,
                entry: {
                  endpoint: '203.0.113.10:51820',
                  publicKey: 'EntryPubKeyMock',
                  privateIpv4: '10.64.0.2',
                  privateIpv6: null,
                },
                exit: {
                  endpoint: '198.51.100.24:51820',
                  publicKey: 'ExitPubKeyMock',
                  privateIpv4: '10.64.0.3',
                  privateIpv6: null,
                },
              },
      },
    };
    emitTunnel();
  };

  if (favorExit) {
    finish();
    return;
  }

  progress.forEach((p, i) => {
    window.setTimeout(() => {
      tunnel = {
        connecting: {
          tunnelType: mode,
          progress: p,
          tunnel: null,
          retryAttempt: 0,
          entryGwId: null,
          exitGwId: null,
        },
      };
      emitTunnel();
    }, 220 * i);
  });
  window.setTimeout(finish, 220 * progress.length + 500);
}

function applyNode(hop: 'entry' | 'exit', node: SelectedNode) {
  if (hop === 'entry') config.entryNode = node;
  else config.exitNode = node;
}

mockIPC(async (cmd, payload) => {
  const p = (payload ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case 'daemon_status':
      return daemonOk;
    case 'get_tunnel_state':
      return tunnel;
    case 'get_vpn_config':
      return { ...config };
    case 'get_account_state':
      return accountState;
    case 'is_account_stored':
      return accountStored;
    case 'get_account_id':
      return 'acc-mock-7f3a91c2';
    case 'get_account_summary':
      return {
        trafficUsedGb: 12n,
        trafficLimitGb: 0n,
        trafficResetTime: null,
        fairUsageDataUnavailable: false,
        accountAddr: 'acc-mock-7f3a91c2',
        canonicalAccountAddr: null,
        authMethods: [],
        isLinked: false,
        fairUsageLeft: true,
        isSubscriptionActive: true,
        isSubscriptionStacked: false,
        subscription: {
          status: 'active',
          subscription: {
            createdOnUtc: '2026-01-01T00:00:00Z',
            lastUpdatedUtc: '2026-01-01T00:00:00Z',
            id: 'sub-mock',
            validUntilUtc: BigInt(Date.parse('2027-01-01T00:00:00Z')),
            validFromUtc: BigInt(Date.parse('2026-01-01T00:00:00Z')),
            status: 'active',
            kind: 'one-year',
            isRecurring: false,
          },
        },
      } satisfies TAccountSummary;
    case 'account_links':
      return {
        signUp: 'https://nym.com/',
        signIn: 'https://nym.com/',
        account: 'https://nym.com/',
      };
    case 'get_gateways': {
      await delay(160);
      const type = p.nodeType as GatewayType;
      return GATEWAYS[type] ?? [];
    }
    case 'get_recent_gateways':
      return {
        entry: GATEWAYS.wg[1].gateways.slice(0, 2),
        exit: GATEWAYS.wg[0].gateways.slice(0, 2),
      };
    case 'get_favorites':
      return { entry: [], exit: [] };
    case 'connect':
      connectNow();
      return tunnel;
    case 'disconnect':
      tunnel = { disconnecting: null };
      emitTunnel();
      window.setTimeout(() => {
        tunnel = 'disconnected';
        emitTunnel();
      }, 350);
      return tunnel;
    case 'reconnect':
      connectNow();
      return null;
    case 'set_vpn_mode': {
      const mode = p.mode as VpnMode;
      config = { ...config, vpnMode: mode };
      emitConfig();
      return null;
    }
    case 'set_node': {
      const hop = p.hop as 'entry' | 'exit';
      const node = p.node as SelectedNode;
      applyNode(hop, node);
      emitConfig();
      return null;
    }
    case 'set_exit_node_class': {
      const cls = p.class as 'any' | 'residential' | 'datacenter';
      config = {
        ...config,
        residentialExit: cls === 'residential',
        datacenterExit: cls === 'datacenter',
      };
      emitConfig();
      return null;
    }
    case 'set_allow_lan':
      config = { ...config, allowLan: p.enabled as boolean };
      emitConfig();
      return null;
    case 'set_no_ipv6':
      config = { ...config, disableIpv6: p.enabled as boolean };
      emitConfig();
      return null;
    case 'set_ad_block':
      config = { ...config, enableAdBlocking: p.enabled as boolean };
      emitConfig();
      return null;
    case 'set_conflict_detection':
      config = { ...config, enableConflictDetection: p.enabled as boolean };
      emitConfig();
      return null;
    case 'set_bridge_mode':
      config = {
        ...config,
        bridgeMode: p.mode as VpndConfig['bridgeMode'],
      };
      emitConfig();
      return null;
    case 'add_account': {
      await delay(500);
      const mnemonic = String(p.mnemonic ?? '');
      if (mnemonic.trim().split(/\s+/).length < 3) {
        throw { message: 'invalid mnemonic', key: 'account-invalid-mnemonic' };
      }
      accountStored = true;
      accountState = 'ready';
      emitLocal('account-state', accountState);
      return null;
    }
    case 'forget_account':
      accountStored = false;
      accountState = 'logged-out';
      emitLocal('account-state', accountState);
      return null;
    case 'refresh_account_state':
    case 'retry_authentication': {
      const next: TAccountState = accountStored ? 'ready' : 'logged-out';
      accountState = next;
      emitLocal('account-state', next);
      return null;
    }
    case 'plugin:app|version':
      return '0.1.0';
    case 'plugin:opener|open_url':
      console.info('[mock] open url', p.url);
      return null;
    default:
      console.warn('[mock] unhandled command', cmd, payload);
      return null;
  }
});

// Push initial daemon status/config once listeners are attached (next tick).
window.setTimeout(() => {
  emitLocal('vpnd-status', daemonOk);
  emitConfig();
  emitLocal('account-state', accountState);
}, 30);

export function setupMock(): void {
  // window._APP is injected here for browser mode
  window._APP = {
    devMode: true,
    updaterEnabled: false,
    noSplash: true,
    defaultVpnMode: initialMode,
    defaultSentry: false,
    defaultNetstats: false,
    defaultBridgeMode: 'off',
    startupError: null,
  };
}
