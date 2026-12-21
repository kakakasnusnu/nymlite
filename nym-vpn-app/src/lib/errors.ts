import type { ErrorKey, TBackendError } from '../types/tauri';

/** Normalise whatever the Tauri bridge rejected with into a BackendError. */
export function normalizeError(e: unknown): TBackendError {
  if (e && typeof e === 'object') {
    const maybe = e as Partial<TBackendError> & { message?: unknown };
    if (typeof maybe.message === 'string') {
      return {
        message: maybe.message,
        key: (maybe.key as ErrorKey | undefined) ?? 'internal',
        data: maybe.data ?? null,
      };
    }
    if ('error' in maybe && typeof maybe.error === 'string') {
      return normalizeError(maybe.error);
    }
  }
  if (typeof e === 'string') {
    try {
      const parsed: unknown = JSON.parse(e);
      if (parsed && typeof parsed === 'object') {
        return normalizeError(parsed);
      }
    } catch {
      // not JSON, fall through
    }
    return { message: e, key: 'internal', data: null };
  }
  return {
    message: e instanceof Error ? e.message : 'Unexpected error',
    key: 'internal',
    data: null,
  };
}

const ERROR_MESSAGES: Partial<Record<ErrorKey, string>> = {
  internal: 'Something went wrong.',
  'vpnd-client': 'The VPN service is not reachable.',
  'not-connected-to-daemon': 'The VPN service is not reachable.',
  'auth-denied': 'The VPN service refused the connection.',
  'account-invalid-mnemonic':
    'That recovery phrase is not valid. Check the words and try again.',
  'account-invalid-secret': 'Those account credentials are not valid.',
  'existing-account': 'An account is already stored on this device.',
  'no-account-stored': 'No account is stored on this device yet.',
  'no-device-stored': 'No device is registered for this account yet.',
  'account-status-not-active':
    'This account is not active. Check your plan at nym.com.',
  'no-subscription': 'This account has no active plan.',
  'bandwidth-exceeded': 'This account has used all of its bandwidth.',
  'max-device-reached': 'This account has reached its device limit.',
  'insufficient-funds': 'The account balance is insufficient.',
  'entry-gw-down': 'The entry gateway went offline.',
  'exit-gw-down-ipv4': 'The exit gateway went offline.',
  'exit-gw-down-ipv6': 'The exit gateway went offline.',
  'exit-gw-routing-error-ipv4': 'The exit gateway had a routing error.',
  'exit-gw-routing-error-ipv6': 'The exit gateway had a routing error.',
  'mixnet-no-bandwidth': 'The mixnet has no bandwidth left for this account.',
  'get-mixnet-entry-countries-query': 'Could not load mixnet entry countries.',
  'get-mixnet-exit-countries-query': 'Could not load mixnet exit countries.',
  'get-wg-countries-query': 'Could not load WireGuard countries.',
};

/** A short, human-friendly message for a backend error. */
export function friendlyError(e: unknown): string {
  const err = normalizeError(e);
  return ERROR_MESSAGES[err.key] ?? (err.message || 'Something went wrong.');
}

export function friendlyErrorFor(key: ErrorKey): string {
  return ERROR_MESSAGES[key] ?? 'Something went wrong.';
}

const TUNNEL_ERRORS: Record<string, string> = {
  'set-firewall-policy': 'Could not apply the firewall rules.',
  'set-dns': 'Could not configure DNS.',
  'set-routing': 'Could not configure routing.',
  'same-entry-and-exit-gw': 'The entry and exit gateways are the same.',
  'performant-entry-gw-unavailable':
    'No entry gateway with enough performance is available.',
  'performant-exit-gw-unavailable':
    'No exit gateway with enough performance is available.',
  'invalid-entry-gw-id': 'The selected entry gateway is not valid.',
  'invalid-exit-gw-id': 'The selected exit gateway is not valid.',
  'entry-gw-has-no-bridge': 'The selected entry gateway has no bridge.',
  'invalid-entry-gw-country': 'No entry gateway is available in that country.',
  'invalid-exit-gw-country': 'No exit gateway is available in that country.',
  'max-devices-reached': 'This account has reached its device limit.',
  'bandwidth-exceeded': 'This account has used all of its bandwidth.',
  'inactive-subscription': 'This account has no active plan.',
  'device-logged-out': 'This device was logged out of the account.',
  'ipv6-unavailable': 'IPv6 is not available on this network.',
  'tun-device': 'Could not create the tunnel device.',
  'tunnel-provider': 'The tunnel provider failed to start.',
  'inactive-account': 'This account is not active.',
  'credential-wasted-on-entry-gateway':
    'A credential was used up on the entry gateway. Retrying may help.',
  'credential-wasted-on-exit-gateway':
    'A credential was used up on the exit gateway. Retrying may help.',
  'need-full-disk-permissions': 'NymLite needs permission to write its data.',
  'split-tunnel': 'Split tunnelling failed to start.',
  'needs-relaxed-independence-criteria':
    'Not enough independent gateways are available for this selection.',
  'needs-device-location': 'Device location is needed for this selection.',
  'credential-fetching-failed': 'Could not fetch connection credentials.',
  'no-credential-available': 'No connection credential is available.',
  'connection-attempts-exceeded':
    'The connection did not succeed after several attempts.',
};

/** Human-friendly description of a `TunnelError` value. */
export function describeTunnelError(error: unknown): string {
  if (typeof error === 'string') {
    return TUNNEL_ERRORS[error] ?? `Connection failed (${error}).`;
  }
  if (error && typeof error === 'object') {
    if ('internal' in error) {
      const detail = (error as { internal?: unknown }).internal;
      return typeof detail === 'string' && detail
        ? `Connection failed: ${detail}`
        : 'Connection failed due to an internal error.';
    }
    if ('error' in error) {
      return friendlyError(error);
    }
  }
  return 'Connection failed.';
}
