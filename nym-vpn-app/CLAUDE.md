# CLAUDE.md

This directory is part of **NymLite**, a fork of `nym-vpn-client` at tag
`nym-vpn-v2026.18.1`. See `../NYMLITE.md` for the fork overview and build
instructions. The upstream note below described the pre-fork stack and is kept
only as historical reference.

## What this app is now

- Tauri 2 desktop client (`src-tauri/`, Rust) + React 19 UI (`src/`, TypeScript).
- The frontend has been rewritten for NymLite:
  - **No Tailwind, no i18n framework, no React Router, no Headless UI.** Plain
    hand-written CSS lives in `src/styles.css` (dark-only token-based design
    system; tokens can be extended for a light theme later).
  - State is a single Zustand store in `src/store/app.ts`.
  - IPC wrappers live in `src/lib/ipc.ts`; do not call `invoke()` directly
    from components.
  - Screens: `src/screens/Connect.tsx`, `Locations.tsx`, `Settings.tsx`,
    `Onboarding.tsx`. Shell: `src/App.tsx` (top bar: Refresh button left,
    centered nav, daemon status right).
  - World map: `public/world-map.svg` (Natural Earth 110m land, generated
    equirectangular SVG) rendered by `src/components/WorldMap.tsx`; map
    projections/zooming live in `src/lib/map.ts`. The Connect map zooms to the
    entry/exit markers; Locations shows the full world with country dots.
  - Refresh button (`refreshExit` in the store + `src/lib/exit-rotation.ts`):
    picks a random eligible exit country for the current mode and class
    preference that has not been used within 24 hours, then selects it via the
    normal `selectNode` path (so class flags are restored). Exit countries are
    recorded from selections and connected tunnels in `localStorage`
    (`nymlite.exit-history`).
  - UI strings are English-only and hardcoded.
  - Upstream conventions in the rest of this file (ESLint, i18next, Tailwind,
    React Router, `npm run lint`, `npm run check`) no longer apply; the
    available scripts are in `package.json` (`dev`, `dev:browser`, `dev:app`,
    `build`, `build:app`, `tscheck`, `tsgen`).
- `src/dev/setup.ts` mocks all Tauri IPC for `npm run dev:browser` (Vite only,
  no Rust). Query params: `?onboard=1`, `?mode=mixnet`, `?pinned=1`.

## Type generation

`src/types/tauri.ts` is generated from the Rust types by `npm run tsgen`
(runs `cargo test` in `src-tauri/`, which executes ts-rs export tests, then
Prettier). `ExitNodeClass` and `VpndConfig.datacenterExit` are NymLite
additions; regenerate after changing any `#[derive(TS)]` type.

## Backend additions (NymLite)

- `commands/tunnel.rs`: `ExitNodeClass` (`any` | `residential` | `datacenter`)
  and the `set_exit_node_class` Tauri command. It drives the daemon's
  `residential_exit` / `datacenter_exit` flags, which are mutually exclusive.
- `vpnd/config/vpnd_config.rs`: exposes `datacenter_exit`.
- `vpnd/client.rs`: `set_residential_exit` / `set_datacenter_exit` RPC wrappers.
- Core patch (see `../NYMLITE.md`): `GatewayFilter::Datacenter`,
  `VpnServiceConfig.datacenter_exit`, RPC `SetDatacenterExit`, config schema
  **v17**.
- Rebrand: `APP_NAME = "NymLite"`, `APP_DIR = "nymlite"`, identifier
  `net.nymlite.client`, binary `NymLite.exe`. The updater plugin, updater
  commands/types and `tauri-plugin-updater` dependency are removed.

## Exit-class semantics

- The exit class preference (`Any` / `Residential` / `Datacenter`) is stored
  in the daemon flags and applies to automatic exits: Automatic, country and
  region selection.
- Pinning a specific exit gateway or choosing a random exit is explicit: the
  UI clears the daemon flags (Any) so the choice is never rejected or narrowed
  by the class filter, while the UI keeps the user's saved preference in
  `localStorage` (`nymlite.exit-class`) for when they return to an automatic,
  country or region exit.
- For entry nodes (and pinned/random exits), the class filter is browse-only;
  `Locations.tsx` shows a hint when the daemon flag is not being applied.
- `selectNode` orders its two IPC calls deliberately (node first when going
  explicit, class first when going automatic) so intermediate `vpn-config`
  events do not overwrite the saved preference.
- A gateway's class comes from its operator's ASN (`asn.kind`):
  `residential` → **Residential**, `other` → **Datacenter**, null → **Unknown**
  (shown, but excluded from both restricted filters).

## Rust backend

```sh
cargo build                         # from nym-vpn-app/src-tauri
cargo test                          # also runs ts-rs type generation
```

The backend uses path dependencies into `../nym-vpn-core/crates/...`, so the
core patch must be present for the app to build.
