// Bindings to `WindowInitEnv` in src-tauri/src/window.rs plus a few globals
// that are read before the React tree mounts.
type StartupError = {
  key: 'internal' | 'db-open' | 'db-locked';
  detail: string | null;
};

type JsEnv = {
  devMode: boolean;
  updaterEnabled: boolean;
  noSplash: boolean;
  defaultVpnMode: 'mixnet' | 'wg';
  defaultSentry: boolean;
  defaultNetstats: boolean;
  defaultBridgeMode: 'off' | 'on' | 'auto';
  startupError: StartupError | null;
};

// eslint-disable-next-line @typescript-eslint/consistent-type-definitions
interface Window {
  _APP: JsEnv;
}
