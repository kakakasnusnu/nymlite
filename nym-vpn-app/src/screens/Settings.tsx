import { useEffect, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import type {
  BridgeMode,
  TAccountState,
  TAccountSummary,
} from '../types/tauri';
import { useApp } from '../store/app';
import { ipc } from '../lib/ipc';
import { friendlyError } from '../lib/errors';
import { Toggle } from '../components/Toggle';
import {
  AlertIcon,
  CheckIcon,
  KeyIcon,
  ShieldIcon,
} from '../components/Icons';

const ACCOUNT_STATE_LABEL: Record<string, string> = {
  ready: 'Ready',
  'logged-out': 'Logged out',
  syncing: 'Syncing…',
  offline: 'Offline',
  decentralised: 'Decentralised account',
  'bandwidth-exceeded': 'Bandwidth limit reached',
  'status-not-active': 'Account not active',
  'no-subscription': 'No active plan',
  'pending-subscription': 'Activating plan…',
  'max-device-reached': 'Device limit reached',
};

function accountStateLabel(state: TAccountState | null): {
  text: string;
  tone: 'ok' | 'warn' | 'err';
} {
  if (!state) return { text: 'Unknown', tone: 'warn' };
  if (typeof state === 'string') {
    if (state === 'ready') return { text: 'Active', tone: 'ok' };
    if (state === 'syncing' || state === 'pending-subscription') {
      return { text: ACCOUNT_STATE_LABEL[state] ?? state, tone: 'warn' };
    }
    return { text: ACCOUNT_STATE_LABEL[state] ?? state, tone: 'err' };
  }
  return { text: friendlyError(state.error), tone: 'err' };
}

function gb(v: bigint | number | undefined): string {
  if (v === undefined) return '—';
  return Number(v).toLocaleString(undefined, { maximumFractionDigits: 2 });
}

export function SettingsScreen() {
  const config = useApp((s) => s.config);
  const daemon = useApp((s) => s.daemon);
  const accountState = useApp((s) => s.accountState);
  const exitClassPref = useApp((s) => s.exitClassPref);
  const setSetting = useApp((s) => s.setSetting);
  const setMode = useApp((s) => s.setMode);
  const selectExitClass = useApp((s) => s.selectExitClass);
  const refreshAccount = useApp((s) => s.refreshAccount);
  const forgetAccount = useApp((s) => s.forgetAccount);
  const notify = useApp((s) => s.notify);

  const [appVersion, setAppVersion] = useState('');
  const [accountId, setAccountId] = useState<string | null>(null);
  const [summary, setSummary] = useState<TAccountSummary | null>(null);
  const [confirmForget, setConfirmForget] = useState(false);
  const [copyLabel, setCopyLabel] = useState('Copy');

  useEffect(() => {
    void getVersion()
      .then(setAppVersion)
      .catch(() => setAppVersion(''));
    void ipc.getAccountId().then(setAccountId).catch(() => {});
    void ipc.getAccountSummary().then(setSummary).catch(() => {});
  }, [accountState]);

  if (!config) {
    return (
      <div className="page">
        <div className="page-head">
          <h1 className="page-title">Settings</h1>
        </div>
        <div className="banner warn">
          <AlertIcon />
          <div>Settings are unavailable until the VPN service is reachable.</div>
        </div>
      </div>
    );
  }

  const stateInfo = accountStateLabel(accountState);
  const mode = config.vpnMode;
  const daemonOk =
    typeof daemon === 'object' && daemon !== null && 'ok' in daemon
      ? daemon.ok
      : null;

  const copyAccountId = async () => {
    if (!accountId) return;
    try {
      await navigator.clipboard.writeText(accountId);
      setCopyLabel('Copied');
      window.setTimeout(() => setCopyLabel('Copy'), 1500);
    } catch {
      setCopyLabel('Copy failed');
    }
  };

  const doRefreshAccount = async () => {
    try {
      await ipc.refreshAccountState(true);
      await refreshAccount();
      setSummary(await ipc.getAccountSummary());
    } catch (e) {
      notify({ kind: 'danger', text: friendlyError(e) });
    }
  };

  const exitIsApplied =
    config.exitNode !== 'random' &&
    !(typeof config.exitNode === 'object' && 'gateway' in config.exitNode);

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">Settings</h1>
          <p className="page-sub">Connection behaviour, defaults and account.</p>
        </div>
      </div>

      <div className="settings-grid">
        {/* ── Connection ─────────────────────────────────────────────── */}
        <div className="card">
          <div className="card-title">Connection</div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">VPN mode</div>
              <div className="set-desc">
                WireGuard is fast two-hop; mixnet adds layered encryption and
                metadata protection.
              </div>
            </div>
            <div className="set-control">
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

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Default exit class</div>
              <div className="set-desc">
                Applied to automatic exit selection (Automatic, country or region).
                Pinning a specific gateway overrides it. Classification is based on
                the gateway operator&apos;s ASN, not the server&apos;s physical
                location.
                {!exitIsApplied && (
                  <div className="set-note">
                    Currently overridden by a pinned or random exit.
                  </div>
                )}
              </div>
            </div>
            <div className="set-control">
              <div
                className="segmented accent"
                role="radiogroup"
                aria-label="Default exit class"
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
                    aria-checked={exitClassPref === o.v}
                    className={exitClassPref === o.v ? 'active' : ''}
                    onClick={() => void selectExitClass(o.v)}
                  >
                    {o.label}
                  </button>
                ))}
              </div>
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Allow LAN</div>
              <div className="set-desc">
                Let devices on your local network reach this machine while connected.
              </div>
            </div>
            <div className="set-control">
              <Toggle
                label="Allow LAN"
                checked={config.allowLan}
                onChange={(v) =>
                  void setSetting('allowLan', v, () => ipc.setAllowLan(v))
                }
              />
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Enable IPv6</div>
              <div className="set-desc">
                Route IPv6 traffic through the tunnel. Disable if your network
                does not support it.
              </div>
            </div>
            <div className="set-control">
              <Toggle
                label="Enable IPv6"
                checked={!config.disableIpv6}
                onChange={(v) =>
                  void setSetting('disableIpv6', !v, () => ipc.setNoIpv6(!v))
                }
              />
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Ad blocking</div>
              <div className="set-desc">
                Block known ad and tracker domains through DNS while connected.
              </div>
            </div>
            <div className="set-control">
              <Toggle
                label="Ad blocking"
                checked={config.enableAdBlocking}
                onChange={(v) =>
                  void setSetting('enableAdBlocking', v, () => ipc.setAdBlock(v))
                }
              />
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Conflict detection</div>
              <div className="set-desc">
                Warn when another VPN, firewall or DNS interceptor is detected.
              </div>
            </div>
            <div className="set-control">
              <Toggle
                label="Conflict detection"
                checked={config.enableConflictDetection}
                onChange={(v) =>
                  void setSetting('enableConflictDetection', v, () =>
                    ipc.setConflictDetection(v),
                  )
                }
              />
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Bridge mode</div>
              <div className="set-desc">
                Route the entry connection through a bridge to get around
                censorship. Auto uses a bridge only when needed.
              </div>
            </div>
            <div className="set-control">
              <div className="segmented" role="radiogroup" aria-label="Bridge mode">
                {(
                  [
                    { v: 'off', label: 'Off' },
                    { v: 'auto', label: 'Auto' },
                    { v: 'on', label: 'On' },
                  ] as const
                ).map((o) => (
                  <button
                    key={o.v}
                    type="button"
                    role="radio"
                    aria-checked={config.bridgeMode === o.v}
                    className={config.bridgeMode === o.v ? 'active' : ''}
                    onClick={() =>
                      void setSetting(
                        'bridgeMode',
                        o.v as BridgeMode,
                        () => ipc.setBridgeMode(o.v),
                      )
                    }
                  >
                    {o.label}
                  </button>
                ))}
              </div>
            </div>
          </div>
        </div>

        {/* ── Account ────────────────────────────────────────────────── */}
        <div className="card">
          <div className="card-title">Account</div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label row gap-8">
                <ShieldIcon width={15} height={15} />
                Status
                <span
                  className={`badge ${
                    stateInfo.tone === 'ok'
                      ? 'residential'
                      : stateInfo.tone === 'warn'
                        ? 'warn'
                        : 'datacenter'
                  }`}
                  style={
                    stateInfo.tone === 'err'
                      ? {
                          background: 'var(--danger-soft)',
                          color: 'var(--danger)',
                        }
                      : undefined
                  }
                >
                  {stateInfo.text}
                </span>
              </div>
              <div className="set-desc">
                {summary?.subscription
                  ? `Plan ${summary.subscription.status} · ${summary.subscription.subscription.kind}`
                  : 'Account status is reported by the VPN service.'}
              </div>
            </div>
            <div className="set-control">
              <button
                type="button"
                className="btn sm"
                onClick={() => void doRefreshAccount()}
              >
                Refresh
              </button>
            </div>
          </div>

          <div className="set-row">
            <div className="set-text">
              <div className="set-label row gap-8">
                <KeyIcon width={15} height={15} />
                Account ID
              </div>
              <div className="set-desc">
                {accountId ? (
                  <span className="mono selectable">{accountId}</span>
                ) : summary?.accountAddr ? (
                  <span className="mono selectable">{summary.accountAddr}</span>
                ) : (
                  'Not available yet.'
                )}
              </div>
            </div>
            <div className="set-control">
              <button
                type="button"
                className="btn sm"
                disabled={!accountId && !summary?.accountAddr}
                onClick={() => void copyAccountId()}
              >
                {copyLabel}
              </button>
            </div>
          </div>

          {summary && (
            <div className="set-row">
              <div className="set-text">
                <div className="set-label">Traffic</div>
                <div className="set-desc">
                  {summary.fairUsageDataUnavailable ? (
                    'Usage data is currently unavailable.'
                  ) : (
                    <>
                      {gb(summary.trafficUsedGb)} GB used
                      {summary.trafficLimitGb > 0n
                        ? ` of ${gb(summary.trafficLimitGb)} GB`
                        : ''}
                    </>
                  )}
                </div>
              </div>
            </div>
          )}

          <div className="set-row">
            <div className="set-text">
              <div className="set-label">Forget this device</div>
              <div className="set-desc">
                Removes the stored account from this device. You can add it again
                with your 24-word recovery phrase.
              </div>
            </div>
            <div className="set-control">
              {confirmForget ? (
                <div className="row gap-6">
                  <button
                    type="button"
                    className="btn sm danger"
                    onClick={() => {
                      setConfirmForget(false);
                      void forgetAccount();
                    }}
                  >
                    <CheckIcon width={12} height={12} />
                    Confirm
                  </button>
                  <button
                    type="button"
                    className="btn sm ghost"
                    onClick={() => setConfirmForget(false)}
                  >
                    Cancel
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="btn sm danger"
                  onClick={() => setConfirmForget(true)}
                >
                  Forget
                </button>
              )}
            </div>
          </div>
        </div>

        {/* ── About ──────────────────────────────────────────────────── */}
        <div className="card">
          <div className="card-title">About</div>
          <div className="set-row">
            <div className="set-text">
              <div className="kv">
                <span>NymLite</span>
                <b>{appVersion ? `v${appVersion}` : '—'}</b>
              </div>
              <div className="kv" style={{ marginTop: 4 }}>
                <span>VPN service</span>
                <b>
                  {daemonOk?.version
                    ? `v${daemonOk.version} · ${daemonOk.network}`
                    : 'not connected'}
                </b>
              </div>
            </div>
          </div>
          <div className="set-row">
            <div className="set-text">
              <div className="set-desc">
                NymLite is an independent, minimal desktop client for the NymVPN
                network built on the open-source nym-vpn-client code. It is
                licensed under the GNU GPL v3. NymVPN is a trademark of its
                respective owner.
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
