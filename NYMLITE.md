# NymLite

NymLite is an independent, minimal Windows desktop client for the NymVPN
network, forked from [`nym-vpn-client`](https://github.com/nymtech/nym-vpn-client)
at tag `nym-vpn-v2026.18.1`. It keeps the upstream `nym-vpnd` daemon and Rust
core, and replaces the React UI with a dark-first, wide layout and an
interactive world map / list locations browser.

NymLite is licensed under the GNU GPL v3, like the upstream code it is based on.
"NymVPN" and "Nym" are trademarks of their respective owner. This is not an
official Nym Technologies release.

## What is different from upstream

### Core (`nym-vpn-core`)

- **Datacenter exit class.** Upstream can restrict auto-selected exits to
  residential ASNs (`residential_exit`). NymLite adds the symmetric
  `datacenter_exit` flag:
  - `nym-gateway-directory`: `GatewayFilter::Datacenter` matches gateways whose
    known ASN is non-residential (`AsnKind::Other`). Gateways without ASN data
    never match a class filter. `build_exit_filters` builds the exit filter set
    and treats the two flags as mutually exclusive (residential wins if both
    are set).
  - `nym-vpn-lib-types` / `nym-vpn-proto`: `GatewayFilter::Datacenter`,
    `VpnServiceConfig.datacenter_exit`, RPC `SetDatacenterExit`, and CLI
    support (`nym-vpnc gateway set --datacenter-exit on`,
    `nym-vpnc gateway get` shows "Datacenter exit",
    `nym-vpnc gateway list --datacenter`).
  - `nym-vpn-lib`: config manager setters keep the flags mutually exclusive.
    Changing a flag persists it without pushing new tunnel settings, so it
    never reconnects an active tunnel. The latest settings are sent before
    every connect and reconnect (and on node/other setting changes), so a new
    flag takes effect from the next connection or node change. Auto-selection
    and the SOCKS5 exit filter respect both flags.
  - Service config schema bumped to **v17** with `datacenter_exit` defaulting to
    `false`. v16 and older configs migrate automatically.
- The flags only affect **automatic exit selection** (Automatic, country or
  region). Pinning a specific gateway or choosing a random gateway is
  unaffected by the class flags.

### Desktop app (`nym-vpn-app`)

- Rebranded to **NymLite** (`net.nymlite.client`, window title, app data dir
  `nymlite`, executable `NymLite.exe`). App data/config is stored under the
  new directory, so it does not clash with an official NymVPN install.
- New React UI (plain CSS design system, no Tailwind/i18n frameworks):
  - **Shell** — horizontal top bar: a Refresh button on the left, centered
    Connect / Locations / Settings buttons, and live status on the right that
    follows daemon reachability and tunnel events (Service connected / Connected
    / Connecting… / Reconnecting… / Disconnecting… / Connection failed /
    Offline; tooltip carries daemon and error detail).
    Refresh picks a fresh exit location for the current mode and class
    preference, skipping any exit country used in the last 24 hours
    (`localStorage` key `nymlite.exit-history`; the cooldown is
    `EXIT_REUSE_COOLDOWN_MS` in `src/lib/exit-rotation.ts`).
  - **Connect** — world map zoomed onto the entry/exit route, with plain dots
    for the entry and exit positions (no map labels). A centered card below
    shows the connection state, timer, symmetrical Entry/Exit summaries, a
    simple rectangular Connect/Disconnect button, and the WireGuard / Mixnet
    mode toggle.
  - **Locations** — Map / List view toggle (remembered in `localStorage` key
    `nymlite.locations-view`). Both views share the search box, Entry/Exit
    switch, Any / Residential / Datacenter class filter with counts, and
    Automatic/Random pills.
    - **Map view** — Locations fills the window width and remaining height. The
      map is an interactive Natural Earth 110m world map rendered as inline SVG
      country polygons in a Web Mercator projection, cropped to 84°N..58°S
      (`scripts/generate-world-map.mjs` generates
      `src/assets/world-countries.ts`), in fill mode: the SVG letterboxes into
      the full stage and dot/overlay coordinates are computed against the actual
      stage size. Pointer drag-to-pan, wheel zoom at the cursor, double-click
      zoom, keyboard shortcuts (+, -, 0, arrows), and zoom / Fit HUD controls.
      Countries that have gateways matching the current filters are highlighted
      and can be hovered and clicked; country dots sit at averaged gateway
      coordinates (sized by gateway count, colored by class; the active
      connection pulses while a staged selection gets a ring). A persistent
      right-hand details rail (380px) shows the selected country's gateways and
      class badges (no resize on selection); the Apply bar sits at the bottom of
      the rail only while a change is staged.
    - **List view** — full-width country rows fill the remaining height and
      scroll internally, with flag, class composition, gateway count and
      Active/Staged badge. A dedicated chevron toggles the row's inline
      regions/gateways; clicking the flag/name selects the whole country. The
      Apply bar is a footer below the list only while a change is staged.
    - **Visual-first selection** — map/list clicks (country, dot, gateway,
      region selector, Automatic/Random) only stage a draft selection and never
      touch the daemon. The Apply bar appears only while a draft exists: it
      summarizes the staged selection and offers `Cancel`, plus `Apply` when
      disconnected (saves for the next connection) or `Apply & reconnect` when
      a tunnel is active. Drafts survive Map/List switches and reset when
      switching Entry/Exit or clicking the already-active Entry/Exit tab.
    - **Selectable items** — the country header in the map rail and the
      flag/name part of each list row select the whole country; gateway rows and
      a selector button on every region header select regions. Region sections
      are accordions: clicking a region header (chevron/name/count) only
      collapses/expands its gateway list and never stages anything; the separate
      compact target button on the right stages the region and leaves the
      collapse state untouched.
    - **Region selection** — for exact US states (`country == "US"`, non-"Other"
      group where every gateway has `location.region === name`) Apply sends the
      native `{ region: name }` node. Every other region (e.g. Moscow, city
      groups, or "Other") is handled client-side: Apply picks a random gateway
      from that region's current filtered (class + search) gateway group and sends
      it as a pinned gateway through the normal `selectNode` path; a new Apply
      rolls again, while reconnect reuses the pinned gateway. The chosen origin
      is remembered per hop in `localStorage` (`nymlite.client-regions`) so the
      region header and the gateway row both show "Active". There is no
      standalone "Whole country" row, no per-item action buttons or helper lines,
      and active/pending choices carry "Active" / "Staged" markers.
    - Class is derived from the operator's ASN (ipinfo), not the server's
      physical location. The "?" help icon next to the class filter explains
      this in a real tooltip (hover, focus or click; Escape/outside click
      dismisses); selecting Residential or Datacenter shows no inline banner.
      Gateways without ASN data are shown as "Unknown" and excluded from both
      restricted filters.
    - Changing the exit class never reconnects an active tunnel; the new class
      applies from the next connection, or immediately when the next automatic
      exit is selected.
  - **Settings** — mode, default exit class, LAN access, IPv6, ad blocking,
    conflict detection, bridge mode, account status/ID/traffic, forget device.
  - **Onboarding** — 24-word recovery phrase entry with links to create/sign
    in to an account.
- New Tauri command `set_exit_node_class(class)` to drive the daemon's
  `residential_exit` / `datacenter_exit` flags. Pinning an exit gateway or
  choosing a random exit clears the daemon restriction (those choices are
  explicit / unconstrained) while the UI keeps the user's class preference for
  when they return to an automatic, country or region exit.
- In-app updater plugin, commands and updater dependency are removed so NymLite
  never pulls official NymVPN builds. The window is always dark.
- Browser preview mode (`npm run dev:browser`) boots the UI against an
  in-memory mock of the IPC bridge and daemon (`?onboard=1`, `?mode=mixnet`).

- A native Rust + egui shell lives in `nymlite-desktop/` (see
  `nymlite-desktop/README.md`). Phases 0–5 and the pre-cutover polish round are
  complete and the shell is cutover-ready; it builds as `NymLite.exe` (Cargo
  package/lib remains `nymlite-app`). Phase 0 was the interactive 174-country
  map spike with pan/zoom/hover/select and a virtualised list; Phase 1 added
  the live bridge to the system `nym-vpnd` over the named-pipe gRPC interface,
  with the legacy daemon/tunnel status pill, tooltip and Retry action on the
  top bar; Phase 1b (Track B: Mullvad-style lockdown mode patched into the
  `nym-vpnd` core) added lockdown persistence. Lockdown persists as
  `lockdown_mode` in the daemon config, is exposed as
  `VpnServiceConfig.lockdown_mode` / `SetLockdownMode` and can be driven from
  the CLI with `nym-vpnc lockdown get` and `nym-vpnc lockdown set on|off`
  (`off` is the offline recovery escape hatch). With it on, the firewall blocks
  clearnet whenever the tunnel is down (disconnected, offline and error
  states), including after an explicit disconnect and from daemon cold start;
  it still allows only cached Nym API endpoints, and graceful service stop
  resets the firewall so no persistent boot-time WFP block is left behind.
  Core tests (150) and 73/73 live gate checks passed. The legacy Tauri app
  above remains the runnable fallback until the owner's manual sign-off and is
  not deleted in the cutover step.

### Deferred for v1

Split tunneling, SOCKS5 proxy, QR pairing, ticketbook purchase, light theme,
Linux/macOS, in-app updater. The upstream commands/types still exist in the
Rust backend, they are just not exposed in the new UI.

## Building

Prerequisites (Windows x64): Rust (MSVC), Visual Studio 2022 Build Tools with
the C++ workload, Windows Driver Kit 10.0.26100, LLVM/Clang, MSYS2, Go,
GnuWin32 Make, Strawberry Perl (before Git's Perl in `PATH`), Protocol Buffers
(`protoc`), and Node.js.

The core workspace has a git dependency with very long paths. On Windows,
check out with a short `CARGO_HOME`/`CARGO_TARGET_DIR`:

```powershell
git config --global core.longpaths true
$env:CARGO_HOME = 'C:\ch'
$env:CARGO_TARGET_DIR = 'C:\t'
```

### Native Windows libraries for the daemon

From a **Visual Studio Developer PowerShell** in `nym-vpn-core`:

```powershell
make -f Windows.mk RELEASE=1
```

This builds `wintun.dll`, `libwg.dll`, `winfw.dll` and the split-tunnel driver
and copies them into `target/release` (or into `CARGO_TARGET_DIR/release` when
that variable is set — copy the DLLs next to `nym-vpnd.exe` accordingly).

### Daemon and CLI

```powershell
cd nym-vpn-core
cargo build -p nym-vpnd -p nym-vpnc --release
```

### Desktop app

```powershell
cd nym-vpn-app
npm install
npm run build        # frontend only (tsc + vite)
npm run build:app    # Tauri app build
```

`npm run tsgen` regenerates `src/types/tauri.ts` from the Rust types with
`cargo test` in `src-tauri`.

## Running

1. Stop and disable the official `nym-vpnd` service if it is installed.
2. Replace the service binary with the locally built, unsigned `nym-vpnd.exe`
   and start the service (`nym-vpnd.exe install-service`). An unsigned daemon
   skips client signature verification, which is required for a self-built
   client. The daemon keeps its data directory (`%ProgramData%\nym-vpnd`), so
   an existing account/ticketbooks keep working.
3. Start `NymLite.exe`.

Quick CLI check of the new flag:

```powershell
nym-vpnc gateway set --datacenter-exit on
nym-vpnc gateway get
```
