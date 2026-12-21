import { useEffect, useState } from 'react';
import { useApp } from './store/app';
import { ConnectScreen } from './screens/Connect';
import { LocationsScreen } from './screens/Locations';
import { SettingsScreen } from './screens/Settings';
import { OnboardingScreen } from './screens/Onboarding';
import type { Hop } from './types/tauri';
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

function daemonInfo(status: ReturnType<typeof useApp.getState>['daemon']): {
  tone: 'ok' | 'warn' | 'err';
  label: string;
  detail: string;
} {
  if (!status) return { tone: 'warn', label: 'Starting…', detail: 'Checking service' };
  if (status === 'down') {
    return {
      tone: 'err',
      label: 'Service offline',
      detail: 'nym-vpnd is not reachable',
    };
  }
  if (status === 'authDenied') {
    return {
      tone: 'err',
      label: 'Service refused',
      detail: 'Authentication denied',
    };
  }
  if ('nonCompat' in status) {
    return {
      tone: 'warn',
      label: 'Version mismatch',
      detail: `Daemon ${status.nonCompat.current.version} needs ${status.nonCompat.requirement}`,
    };
  }
  return {
    tone: 'ok',
    label: 'Service connected',
    detail: status.ok
      ? `v${status.ok.version} · ${status.ok.network}`
      : 'Connected',
  };
}

export default function App() {
  const booted = useApp((s) => s.booted);
  const bootError = useApp((s) => s.bootError);
  const daemon = useApp((s) => s.daemon);
  const tunnel = useApp((s) => s.tunnel);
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

  const daemonState = daemonInfo(daemon);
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
          className="top-status"
          title={`${daemonState.label} — ${daemonState.detail}`}
        >
          <span
            className={`dot ${
              daemonState.tone === 'ok'
                ? 'ok'
                : daemonState.tone === 'warn'
                  ? 'warn pulse'
                  : 'err'
            }`}
          />
          <span className="top-status-label">{daemonState.label}</span>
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
