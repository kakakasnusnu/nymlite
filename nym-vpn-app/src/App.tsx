import { useEffect, useState } from 'react';
import { useApp } from './store/app';
import { ConnectScreen } from './screens/Connect';
import { LocationsScreen } from './screens/Locations';
import { SettingsScreen } from './screens/Settings';
import { OnboardingScreen } from './screens/Onboarding';
import type { Hop, TTunnelState, VpndStatus } from './types/tauri';
import { describeTunnelError } from './lib/errors';
import { ipc } from './lib/ipc';
import {
  AlertIcon,
  GearIcon,
  GlobeIcon,
  PowerIcon,
  RefreshIcon,
} from './components/Icons';

type Screen = 'connect' | 'locations' | 'settings';

// The main window is created hidden so there is no white flash before the
// dark UI paints. Show it once, as soon as the first render is committed.
let windowShown = false;

type StatusInfo = {
  tone: 'ok' | 'warn' | 'err';
  pulse: boolean;
  label: string;
  detail: string;
};

/**
 * Top-bar status: daemon reachability first, then the live tunnel state from
 * `tunnel-state` events (connected / connecting / reconnecting / disconnecting
 * / offline / failed). Updates as soon as the daemon emits a new state.
 */
function statusInfo(
  daemon: VpndStatus | null,
  tunnel: TTunnelState,
  tunnelError: string | null,
): StatusInfo {
  if (!daemon) {
    return {
      tone: 'warn',
      pulse: true,
      label: 'Starting…',
      detail: 'Checking service',
    };
  }
  if (daemon === 'down') {
    return {
      tone: 'err',
      pulse: false,
      label: 'Service offline',
      detail: 'nym-vpnd is not reachable',
    };
  }
  if (daemon === 'authDenied') {
    return {
      tone: 'err',
      pulse: false,
      label: 'Service refused',
      detail: 'Authentication denied',
    };
  }
  if ('nonCompat' in daemon) {
    return {
      tone: 'warn',
      pulse: false,
      label: 'Version mismatch',
      detail: `Daemon ${daemon.nonCompat.current.version} needs ${daemon.nonCompat.requirement}`,
    };
  }

  const serviceDetail = daemon.ok
    ? `daemon v${daemon.ok.version} · ${daemon.ok.network}`
    : 'daemon reachable';

  if (typeof tunnel === 'object' && tunnel !== null) {
    if ('connected' in tunnel) {
      return {
        tone: 'ok',
        pulse: false,
        label: 'Connected',
        detail: `Tunnel active · ${serviceDetail}`,
      };
    }
    if ('connecting' in tunnel) {
      const attempt = tunnel.connecting.retryAttempt;
      return {
        tone: 'warn',
        pulse: true,
        label: attempt > 0 ? 'Reconnecting…' : 'Connecting…',
        detail:
          attempt > 0
            ? `Retry attempt ${attempt} · ${serviceDetail}`
            : `Establishing the tunnel · ${serviceDetail}`,
      };
    }
    if ('disconnecting' in tunnel) {
      const action = tunnel.disconnecting;
      const reconnecting = action === 'reconnect' || action === 'offline';
      return {
        tone: 'warn',
        pulse: true,
        label: reconnecting ? 'Reconnecting…' : 'Disconnecting…',
        detail: reconnecting
          ? `${
              action === 'offline'
                ? 'Network lost, rejoining'
                : 'Reconnecting the tunnel'
            } · ${serviceDetail}`
          : `Closing the tunnel · ${serviceDetail}`,
      };
    }
    if ('offline' in tunnel) {
      return {
        tone: 'warn',
        pulse: tunnel.offline.reconnect,
        label: tunnel.offline.reconnect ? 'Reconnecting…' : 'Offline',
        detail: `${
          tunnel.offline.reconnect
            ? 'Waiting for the network to come back'
            : 'No network connection'
        } · ${serviceDetail}`,
      };
    }
    if ('error' in tunnel) {
      return {
        tone: 'err',
        pulse: false,
        label: 'Connection failed',
        detail: `${
          tunnelError ?? describeTunnelError(tunnel.error)
        } · ${serviceDetail}`,
      };
    }
  }

  return {
    tone: 'ok',
    pulse: false,
    label: 'Service connected',
    detail: serviceDetail,
  };
}

export default function App() {
  const booted = useApp((s) => s.booted);
  const bootError = useApp((s) => s.bootError);
  const daemon = useApp((s) => s.daemon);
  const tunnel = useApp((s) => s.tunnel);
  const tunnelError = useApp((s) => s.tunnelError);
  const accountStored = useApp((s) => s.accountStored);
  const notice = useApp((s) => s.notice);
  const init = useApp((s) => s.init);
  const dismissNotice = useApp((s) => s.dismissNotice);
  const refreshAccount = useApp((s) => s.refreshAccount);
  const refreshExit = useApp((s) => s.refreshExit);
  const refreshBusy = useApp((s) => s.refreshBusy);

  const [screen, setScreen] = useState<Screen>('connect');
  const [hop, setHop] = useState<Hop>('exit');

  useEffect(() => {
    if (windowShown) return;
    windowShown = true;
    ipc.showMainWindow().catch((e: unknown) => console.error(e));
  }, []);

  useEffect(() => {
    void init();
  }, [init]);

  if (!booted) {
    return (
      <div className="boot">
        <img src="/icon.svg" alt="" width={44} height={44} />
        <div className="spinner" />
        <span>Starting NymLite…</span>
      </div>
    );
  }

  if (accountStored === false) {
    return <OnboardingScreen />;
  }

  const status = statusInfo(daemon, tunnel, tunnelError);
  const connected =
    typeof tunnel === 'object' && tunnel !== null && 'connected' in tunnel;

  const openLocations = (nextHop: Hop) => {
    setHop(nextHop);
    setScreen('locations');
  };

  return (
    <div className="shell">
      <header className="topbar">
        <button
          type="button"
          className={`top-refresh ${refreshBusy ? 'spinning' : ''}`}
          disabled={refreshBusy}
          onClick={() => void refreshExit()}
          title="Change to a fresh exit location — none used in the last 24 hours is picked again"
          aria-label="Refresh exit location"
        >
          <RefreshIcon />
          <span>{refreshBusy ? 'Changing…' : 'Refresh'}</span>
        </button>

        <nav className="top-nav" aria-label="Main navigation">
          <button
            type="button"
            className={`top-nav-btn ${screen === 'connect' ? 'active' : ''}`}
            onClick={() => setScreen('connect')}
            aria-current={screen === 'connect' ? 'page' : undefined}
          >
            <PowerIcon />
            Connect
            {connected && <span className="nav-live" aria-label="Connected" />}
          </button>
          <button
            type="button"
            className={`top-nav-btn ${screen === 'locations' ? 'active' : ''}`}
            onClick={() => setScreen('locations')}
            aria-current={screen === 'locations' ? 'page' : undefined}
          >
            <GlobeIcon />
            Locations
          </button>
          <button
            type="button"
            className={`top-nav-btn ${screen === 'settings' ? 'active' : ''}`}
            onClick={() => setScreen('settings')}
            aria-current={screen === 'settings' ? 'page' : undefined}
          >
            <GearIcon />
            Settings
          </button>
        </nav>

        <div
          className={`top-status ${status.tone}`}
          role="status"
          aria-live="polite"
          title={`${status.label} — ${status.detail}`}
        >
          <span
            className={`dot ${status.tone} ${status.pulse ? 'pulse' : ''}`}
          />
          <span className="top-status-label">{status.label}</span>
          {(daemon === 'down' || daemon === 'authDenied') && (
            <button
              type="button"
              className="top-retry"
              onClick={() => void refreshAccount()}
            >
              Retry
            </button>
          )}
        </div>
      </header>

      <main
        className={`main ${
          screen === 'connect'
            ? 'main-connect'
            : screen === 'locations'
              ? 'main-locations'
              : ''
        }`}
      >
        {bootError && (
          <div className="boot-error">
            <div className="banner danger" role="alert">
              <AlertIcon />
              <div>{bootError}</div>
            </div>
          </div>
        )}

        {screen === 'connect' && (
          <ConnectScreen onEditNode={(h) => openLocations(h)} />
        )}
        {screen === 'locations' && (
          <LocationsScreen hop={hop} onHopChange={setHop} />
        )}
        {screen === 'settings' && <SettingsScreen />}
      </main>

      {notice && (
        <div className={`notice-toast banner ${notice.kind}`} role="status">
          <AlertIcon />
          <div>{notice.text}</div>
          <button
            type="button"
            className="btn sm ghost"
            onClick={dismissNotice}
          >
            Dismiss
          </button>
        </div>
      )}
    </div>
  );
}
