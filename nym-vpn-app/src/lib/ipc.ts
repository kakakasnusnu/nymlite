import { invoke } from '@tauri-apps/api/core';
import type {
  AccountLinks,
  BridgeMode,
  BridgeTransport,
  Cli,
  ExitNodeClass,
  Favorite,
  Favorites,
  FrontingMode,
  GatewayType,
  GatewaysByCountry,
  Hop,
  OsInfo,
  RecentGateways,
  SelectedNode,
  TAccountMode,
  TAccountState,
  TAccountSummary,
  TTunnelState,
  VpnMode,
  VpndConfig,
  VpndStatus,
} from '../types/tauri';

/**
 * Typed wrappers around the Tauri commands we use. Argument names follow the
 * camelCase convention expected by Tauri for the snake_case Rust parameters.
 */
export const ipc = {
  // ── daemon / app ────────────────────────────────────────────────────────
  daemonStatus: () => invoke<VpndStatus>('daemon_status'),
  showMainWindow: () => invoke<void>('show_main_window'),
  retryAuthentication: () => invoke<void>('retry_authentication'),
  cliArgs: () => invoke<Cli>('cli_args'),
  osInfo: () => invoke<OsInfo>('os_info'),

  // ── tunnel ──────────────────────────────────────────────────────────────
  getTunnelState: () => invoke<TTunnelState>('get_tunnel_state'),
  getVpnConfig: () => invoke<VpndConfig | null>('get_vpn_config'),
  connect: () => invoke<TTunnelState>('connect'),
  disconnect: () => invoke<TTunnelState>('disconnect'),
  reconnect: () => invoke<void>('reconnect'),
  setVpnMode: (mode: VpnMode) => invoke<void>('set_vpn_mode', { mode }),
  setNode: (hop: Hop, node: SelectedNode) =>
    invoke<void>('set_node', { node, hop }),
  setExitNodeClass: (cls: ExitNodeClass) =>
    invoke<void>('set_exit_node_class', { class: cls }),
  setAllowLan: (enabled: boolean) =>
    invoke<void>('set_allow_lan', { enabled }),
  setNoIpv6: (enabled: boolean) => invoke<void>('set_no_ipv6', { enabled }),
  setAdBlock: (enabled: boolean) => invoke<void>('set_ad_block', { enabled }),
  setConflictDetection: (enabled: boolean) =>
    invoke<void>('set_conflict_detection', { enabled }),
  setBridgeMode: (mode: BridgeMode) =>
    invoke<void>('set_bridge_mode', { mode }),
  setFrontingMode: (mode: FrontingMode) =>
    invoke<void>('set_fronting_mode', { mode }),
  setTransportPreference: (transport: BridgeTransport | null) =>
    invoke<void>('set_transport_preference', { transport }),
  getDefaultDns: () => invoke<string[]>('get_default_dns'),
  setCustomDnsEnabled: (enabled: boolean) =>
    invoke<void>('set_custom_dns_enabled', { enabled }),
  setCustomDns: (dns: string[]) => invoke<void>('set_custom_dns', { dns }),

  // ── gateways ────────────────────────────────────────────────────────────
  getGateways: (nodeType: GatewayType) =>
    invoke<GatewaysByCountry[]>('get_gateways', { nodeType }),
  getRecentGateways: (vpnMode: VpnMode) =>
    invoke<RecentGateways>('get_recent_gateways', { vpnMode }),
  getFavorites: () => invoke<Favorites>('get_favorites'),
  addFavorite: (hop: Hop, favorite: Favorite) =>
    invoke<void>('add_favorite', { hop, favorite }),
  removeFavorite: (hop: Hop, favorite: Favorite) =>
    invoke<void>('remove_favorite', { hop, favorite }),

  // ── account ─────────────────────────────────────────────────────────────
  getAccountState: () => invoke<TAccountState>('get_account_state'),
  isAccountStored: () => invoke<boolean>('is_account_stored'),
  getAccountSummary: () =>
    invoke<TAccountSummary | null>('get_account_summary'),
  getAccountId: () => invoke<string | null>('get_account_id'),
  getCanonicalAccountId: () =>
    invoke<string | null>('get_canonical_account_id'),
  getDeviceId: () => invoke<string | null>('get_device_id'),
  getAccountMode: () => invoke<TAccountMode | null>('get_account_mode'),
  accountLinks: (locale = 'en') =>
    invoke<AccountLinks>('account_links', { locale }),
  addAccount: (mnemonic: string) =>
    invoke<void>('add_account', { mnemonic, signature: null }),
  forgetAccount: () => invoke<void>('forget_account'),
  refreshAccountState: (force = true) =>
    invoke<void>('refresh_account_state', { force }),
};
