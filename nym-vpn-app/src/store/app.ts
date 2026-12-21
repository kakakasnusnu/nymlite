import { create } from 'zustand';
import { ipc } from '../lib/ipc';
import { onEvent } from '../lib/bus';
import { friendlyError, describeTunnelError } from '../lib/errors';
import {
  ClassFilter,
  daemonClassFromConfig,
  findGateway,
  formatRelativeTime,
  gatewayClass,
  gatewayTypesForMode,
  isAutoNode,
  isCountryNode,
  isGatewayNode,
  isRandomNode,
  isRegionNode,
  matchesFilter,
  resolveNode,
  typeForHop,
} from '../lib/nodes';
import {
  pickFreshExitLocation,
  recordExitLocation,
} from '../lib/exit-rotation';
import type {
  ExitNodeClass,
  GatewayType,
  GatewaysByCountry,
  Hop,
  SelectedNode,
  TAccountState,
  TTunnelState,
  TunnelStateEvent,
  VpnMode,
  VpndConfig,
  VpndStatus,
} from '../types/tauri';

const PREF_KEY = 'nymlite.exit-class';

function loadPref(): ExitNodeClass | null {
  try {
    const v = localStorage.getItem(PREF_KEY);
    if (v === 'any' || v === 'residential' || v === 'datacenter') return v;
  } catch {
    // ignore storage failures
  }
  return null;
}

function savePref(cls: ExitNodeClass): void {
  try {
    localStorage.setItem(PREF_KEY, cls);
  } catch {
    // ignore
  }
}

/** Exit class preference only controls auto-selected exits. */
function exitUsesClassFilter(node: SelectedNode): boolean {
  return isAutoNode(node) || isCountryNode(node) || isRegionNode(node);
}

/** Resolve the country of the exit gateway the tunnel is actually using. */
function exitCountryFromTunnel(
  tunnel: TTunnelState,
  config: VpndConfig | null,
  gateways: Partial<Record<GatewayType, GatewaysByCountry[]>>,
): string | null {
  if (!config || typeof tunnel !== 'object' || tunnel === null) return null;
  if (!('connected' in tunnel)) return null;
  const type = typeForHop(config.vpnMode, 'exit');
  const gw = findGateway(gateways[type], tunnel.connected.exitGwId);
  return gw?.country.code ?? null;
}

export type Notice = { kind: 'info' | 'warn' | 'danger'; text: string };

/** Remembers that a pinned gateway was picked for a client-side region. */
export type ClientRegionMark = {
  gatewayId: string;
  countryCode: string;
  region: string;
};

export type ClientRegionMarks = Partial<Record<Hop, ClientRegionMark>>;

const REGION_KEY = 'nymlite.client-regions';

function loadClientRegions(): ClientRegionMarks {
  try {
    const raw = localStorage.getItem(REGION_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return {};
    const out: ClientRegionMarks = {};
    for (const hop of ['entry', 'exit'] as const) {
      const value = (parsed as Record<string, unknown>)[hop];
      if (!value || typeof value !== 'object') continue;
      const rec = value as Record<string, unknown>;
      if (
        typeof rec.gatewayId === 'string' &&
        typeof rec.countryCode === 'string' &&
        typeof rec.region === 'string'
      ) {
        out[hop] = {
          gatewayId: rec.gatewayId,
          countryCode: rec.countryCode,
          region: rec.region,
        };
      }
    }
    return out;
  } catch {
    return {};
  }
}

function saveClientRegions(marks: ClientRegionMarks): void {
  try {
    localStorage.setItem(REGION_KEY, JSON.stringify(marks));
  } catch {
    // ignore storage failures
  }
}

type AppState = {
  booted: boolean;
  bootError: string | null;
  daemon: VpndStatus | null;
  tunnel: TTunnelState;
  tunnelError: string | null;
  config: VpndConfig | null;
  accountState: TAccountState | null;
  accountStored: boolean | null;
  /** UI preference for the exit class filter (persisted locally). */
  exitClassPref: ExitNodeClass;
  gateways: Partial<Record<GatewayType, GatewaysByCountry[]>>;
  gatewaysLoading: Partial<Record<GatewayType, boolean>>;
  gatewaysError: Partial<Record<GatewayType, string>>;
  busyConnect: boolean;
  refreshBusy: boolean;
  notice: Notice | null;
  /** Client-side region selections, keyed by hop. */
  clientRegions: ClientRegionMarks;

  init: () => Promise<void>;
  applyConfig: (config: VpndConfig) => void;
  dismissNotice: () => void;
  notify: (n: Notice | null) => void;
  refreshAccount: () => Promise<void>;
  connect: () => Promise<void>;
  disconnect: () => Promise<void>;
  setMode: (mode: VpnMode) => Promise<void>;
  /** Save/apply a hop selection. Resolves false when the daemon call failed. */
  selectNode: (
    hop: Hop,
    node: SelectedNode,
    regionMark?: ClientRegionMark | null,
  ) => Promise<boolean>;
  refreshExit: () => Promise<void>;
  selectExitClass: (cls: ClassFilter) => Promise<void>;
  loadGateways: (type: GatewayType, force?: boolean) => Promise<void>;
  ensureGatewaysForMode: (mode: VpnMode) => void;
  setSetting: <K extends keyof VpndConfig>(
    key: K,
    value: VpndConfig[K],
    call: () => Promise<void>,
  ) => Promise<void>;
  addAccount: (mnemonic: string) => Promise<void>;
  forgetAccount: () => Promise<void>;
};

let eventsBound = false;

export const useApp = create<AppState>((set, get) => ({
  booted: false,
  bootError: null,
  daemon: null,
  tunnel: 'disconnected',
  tunnelError: null,
  config: null,
  accountState: null,
  accountStored: null,
  exitClassPref: loadPref() ?? 'any',
  gateways: {},
  gatewaysLoading: {},
  gatewaysError: {},
  busyConnect: false,
  refreshBusy: false,
  notice: null,
  clientRegions: loadClientRegions(),

  init: async () => {
    if (!eventsBound) {
      eventsBound = true;
      await onEvent<TunnelStateEvent>('tunnel-state', (payload) => {
        set({
          tunnel: payload.state,
          tunnelError: payload.error
            ? (payload.error.message ?? friendlyError(payload.error))
            : null,
        });
        const exitCode = exitCountryFromTunnel(
          payload.state,
          get().config,
          get().gateways,
        );
        if (exitCode) recordExitLocation(exitCode);
      });
      await onEvent<VpndConfig>('vpn-config', (config) => {
        get().applyConfig(config);
      });
      await onEvent<VpndStatus>('vpnd-status', (status) => {
        set({ daemon: status });
        const ok = typeof status === 'object' && status !== null && 'ok' in status;
        if (ok) {
          const cfg = get().config;
          const mode = cfg?.vpnMode ?? 'wg';
          get().ensureGatewaysForMode(mode);
        }
      });
      await onEvent<TAccountState>('account-state', (state) => {
        const stored = state !== 'logged-out';
        set({ accountState: state, accountStored: stored });
      });
    }

    try {
      const [tunnel, daemon, config, accountState, accountStored] =
        await Promise.all([
          ipc.getTunnelState().catch(() => 'disconnected' as TTunnelState),
          ipc.daemonStatus().catch(() => 'down' as VpndStatus),
          ipc.getVpnConfig().catch(() => null),
          ipc.getAccountState().catch(() => null),
          ipc.isAccountStored().catch(() => null),
        ]);

      const pref = loadPref();
      let exitClassPref: ExitNodeClass = pref ?? 'any';
      if (config) {
        if (!pref) exitClassPref = daemonClassFromConfig(config);
        if (!isGatewayNode(config.exitNode) && exitUsesClassFilter(config.exitNode)) {
          exitClassPref = daemonClassFromConfig(config);
          savePref(exitClassPref);
        }
      }

      set({
        booted: true,
        tunnel,
        daemon,
        config,
        accountState,
        accountStored,
        exitClassPref,
      });

      if (config) get().ensureGatewaysForMode(config.vpnMode);
    } catch (e) {
      set({ booted: true, bootError: friendlyError(e) });
    }
  },

  applyConfig: (config: VpndConfig) => {
    const prev = get().config;
    const pref = get().exitClassPref;
    let nextPref = pref;
    if (exitUsesClassFilter(config.exitNode)) {
      nextPref = daemonClassFromConfig(config);
      savePref(nextPref);
    }
    set({ config, exitClassPref: nextPref });
    if (!prev || prev.vpnMode !== config.vpnMode) {
      get().ensureGatewaysForMode(config.vpnMode);
    }
  },

  dismissNotice: () => set({ notice: null }),
  notify: (n) => set({ notice: n }),

  refreshAccount: async () => {
    try {
      const [accountState, accountStored] = await Promise.all([
        ipc.getAccountState(),
        ipc.isAccountStored(),
      ]);
      set({ accountState, accountStored });
    } catch (e) {
      set({ notice: { kind: 'danger', text: friendlyError(e) } });
    }
  },

  connect: async () => {
    set({ busyConnect: true, tunnelError: null });
    try {
      const tunnel = await ipc.connect();
      set({ tunnel });
    } catch (e) {
      set({ tunnelError: friendlyError(e) });
    } finally {
      set({ busyConnect: false });
    }
  },

  disconnect: async () => {
    set({ busyConnect: true });
    try {
      const tunnel = await ipc.disconnect();
      set({ tunnel });
    } catch (e) {
      set({ notice: { kind: 'danger', text: friendlyError(e) } });
    } finally {
      set({ busyConnect: false });
    }
  },

  setMode: async (mode) => {
    const config = get().config;
    if (!config || config.vpnMode === mode) return;
    await get().setSetting('vpnMode', mode, () => ipc.setVpnMode(mode));
    get().ensureGatewaysForMode(mode);
  },

  selectNode: async (hop, node, regionMark = null) => {
    const { config, exitClassPref } = get();
    if (!config) return false;

    // A pinned gateway or a random exit is explicit: the daemon's class
    // restriction is switched off so the choice is never rejected or narrowed,
    // while the browse preference is kept for the next automatic exit.
    const explicitExit =
      hop === 'exit' && (isGatewayNode(node) || isRandomNode(node));
    const filteredExit = hop === 'exit' && exitUsesClassFilter(node);

    const optimistic: Partial<VpndConfig> = {
      [hop === 'entry' ? 'entryNode' : 'exitNode']: node,
    } as Partial<VpndConfig>;

    if (explicitExit) {
      optimistic.residentialExit = false;
      optimistic.datacenterExit = false;
    }
    const prev = { ...config };
    set({ config: { ...config, ...optimistic } });

    // Order matters: `vpn-config` events emitted between the two calls must not
    // make the store mistake the transient flags for the user's preference.
    // - Going explicit: detach the node from class filtering first.
    // - Going automatic/country/region: restore the saved class first.
    try {
      if (explicitExit) {
        await ipc.setNode('exit', node);
        await ipc.setExitNodeClass('any');
      } else if (filteredExit) {
        await ipc.setExitNodeClass(exitClassPref);
        await ipc.setNode('exit', node);
      } else {
        await ipc.setNode(hop, node);
      }
    } catch (e) {
      set({
        config: prev,
        notice: { kind: 'danger', text: friendlyError(e) },
      });
      return false;
    }

    const nextRegions = { ...get().clientRegions };
    let regionsChanged = false;
    if (regionMark) {
      nextRegions[hop] = regionMark;
      regionsChanged = true;
    } else if (nextRegions[hop]) {
      delete nextRegions[hop];
      regionsChanged = true;
    }
    if (regionsChanged) {
      saveClientRegions(nextRegions);
      set({ clientRegions: nextRegions });
    }

    if (hop === 'exit') {
      const type = typeForHop(config.vpnMode, 'exit');
      const view = resolveNode(node, get().gateways[type]);
      if (view.countryCode) recordExitLocation(view.countryCode);
    }
    return true;
  },

  refreshExit: async () => {
    if (get().refreshBusy) return;
    const config = get().config;
    if (!config) return;
    set({ refreshBusy: true });
    try {
      const type = typeForHop(config.vpnMode, 'exit');
      if (!get().gateways[type]) await get().loadGateways(type);
      const list = get().gateways[type];
      if (!list || list.length === 0) {
        set({
          notice: {
            kind: 'danger',
            text: 'Exit locations are not available yet. Try again in a moment.',
          },
        });
        return;
      }

      const pref = get().exitClassPref;
      const candidates = list
        .map((c) => ({
          code: c.country.code,
          name: c.country.name,
          count: c.gateways.filter((gw) =>
            matchesFilter(gatewayClass(gw), pref),
          ).length,
        }))
        .filter((c) => c.count > 0)
        .map(({ code, name }) => ({ code, name }));

      if (candidates.length === 0) {
        set({
          notice: {
            kind: 'warn',
            text:
              pref === 'any'
                ? 'No exit locations are available.'
                : `No ${pref} exit locations are available.`,
          },
        });
        return;
      }

      const tunnel = get().tunnel;
      let currentCode = resolveNode(config.exitNode, list).countryCode ?? null;
      if (!currentCode) {
        currentCode = exitCountryFromTunnel(tunnel, config, get().gateways);
      }

      const pick = pickFreshExitLocation(candidates, currentCode);
      if (!pick.ok) {
        const wait =
          pick.retryInMs !== null ? formatRelativeTime(pick.retryInMs) : null;
        set({
          notice: {
            kind: 'warn',
            text: wait
              ? `Every eligible exit location was used within the last 24h. A fresh one is available in ${wait}.`
              : 'No other eligible exit locations are available.',
          },
        });
        return;
      }

      await get().selectNode('exit', {
        country: { code: pick.candidate.code },
      });
      const after = get().config;
      const changed =
        after !== null &&
        isCountryNode(after.exitNode) &&
        after.exitNode.country.code.toLowerCase() ===
          pick.candidate.code.toLowerCase();
      if (changed) {
        set({
          notice: {
            kind: 'info',
            text: `Exit changed to ${pick.candidate.name}. It won't be picked again for 24h.`,
          },
        });
      }
    } finally {
      set({ refreshBusy: false });
    }
  },

  selectExitClass: async (cls) => {
    const { config } = get();
    const pref: ExitNodeClass = cls === 'any' ? 'any' : cls;
    savePref(pref);
    set({ exitClassPref: pref });

    if (!config) return;
    const exitNode = config.exitNode;
    // Browse-only when the exit is pinned or random; no daemon flag change.
    if (!exitUsesClassFilter(exitNode) || isRandomNode(exitNode)) return;

    const prev = { ...config };
    set({
      config: {
        ...config,
        residentialExit: pref === 'residential',
        datacenterExit: pref === 'datacenter',
      },
    });
    try {
      await ipc.setExitNodeClass(pref);
    } catch (e) {
      set({
        config: prev,
        exitClassPref: daemonClassFromConfig(prev),
        notice: { kind: 'danger', text: friendlyError(e) },
      });
    }
  },

  loadGateways: async (type, force = false) => {
    const { gateways, gatewaysLoading } = get();
    if (!force && gateways[type]) return;
    if (gatewaysLoading[type]) return;
    set({
      gatewaysLoading: { ...get().gatewaysLoading, [type]: true },
      gatewaysError: { ...get().gatewaysError, [type]: undefined },
    });
    try {
      const list = await ipc.getGateways(type);
      set({
        gateways: { ...get().gateways, [type]: list },
        gatewaysLoading: { ...get().gatewaysLoading, [type]: false },
      });
      const cfg = get().config;
      if (cfg && type === typeForHop(cfg.vpnMode, 'exit')) {
        const exitCode = exitCountryFromTunnel(
          get().tunnel,
          cfg,
          get().gateways,
        );
        if (exitCode) recordExitLocation(exitCode);
      }
    } catch (e) {
      set({
        gatewaysLoading: { ...get().gatewaysLoading, [type]: false },
        gatewaysError: {
          ...get().gatewaysError,
          [type]: friendlyError(e),
        },
      });
    }
  },

  ensureGatewaysForMode: (mode) => {
    for (const t of gatewayTypesForMode(mode)) {
      void get().loadGateways(t);
    }
  },

  setSetting: async (key, value, call) => {
    const config = get().config;
    if (!config) return;
    const prev = { ...config };
    set({ config: { ...config, [key]: value } });
    try {
      await call();
    } catch (e) {
      set({
        config: prev,
        notice: { kind: 'danger', text: friendlyError(e) },
      });
    }
  },

  addAccount: async (mnemonic) => {
    const words = mnemonic.trim().split(/\s+/).filter(Boolean);
    if (words.length === 0) {
      throw new Error('Enter your 24-word recovery phrase.');
    }
    await ipc.addAccount(words.join(' '));
    set({ accountStored: true });
    get().refreshAccount();
    if (get().config) {
      get().ensureGatewaysForMode(get().config!.vpnMode);
    }
  },

  forgetAccount: async () => {
    try {
      await ipc.forgetAccount();
      set({ accountStored: false, accountState: 'logged-out' });
    } catch (e) {
      set({ notice: { kind: 'danger', text: friendlyError(e) } });
    }
  },
}));

/** Human-friendly text for the current tunnel failure. */
export function tunnelErrorText(
  tunnel: TTunnelState,
  fallback: string | null,
): string | null {
  if (tunnel && typeof tunnel === 'object' && 'error' in tunnel) {
    return describeTunnelError(tunnel.error);
  }
  return fallback;
}
