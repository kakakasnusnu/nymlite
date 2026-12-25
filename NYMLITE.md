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
    never match a class filter. `build_exit_filters` builds the exit filter
    set from the flags. The flags are kept mutually exclusive at the
    config layer (setters and config conversions: residential wins if
    both somehow end up set there). `build_exit_filters` itself does
    not normalize: given both flags directly it emits both class
    filters, i.e. an unsatisfiable gateway set — callers must not
    construct that combination.
  - `nym-vpn-lib-types` / `nym-vpn-proto`: `GatewayFilter::Datacenter`,
    `VpnServiceConfig.datacenter_exit`, RPC `SetDatacenterExit`, and CLI
    support (`nym-vpnc gateway set --datacenter-exit on`,
    `nym-vpnc gateway get` shows "Datacenter exit",
    `nym-vpnc gateway list --datacenter`).
  - `nym-vpn-lib`: config manager setters keep the flags mutually exclusive.
    Changing a flag persists it and pushes the new tunnel settings, but
    `ConnectedState` treats an exit-class-only diff as no-reconnect, so it
    never bounces an active tunnel. The latest settings are sent before
    every connect and reconnect (and on node/other setting changes), so a new
    flag takes effect from the next connection or node change. Auto-selection
    and the SOCKS5 exit filter respect both flags.
  - Service config schema bumped to **v17** with `datacenter_exit` defaulting to
    `false`. v16 and older configs migrate automatically.
- The flags only affect **automatic exit selection** (Automatic, country or
  region). Pinning a specific gateway or choosing a random gateway is
  unaffected by the class flags.

### Desktop app (`nymlite-desktop`)

- Native Rust + egui Windows shell (no Tauri/WebView2) producing `NymLite.exe`;
  see `nymlite-desktop/README.md` for status, architecture and build steps.
  It replaces the legacy Tauri app, which was retired (sources and CI entries
  removed) after the owner's sign-off; parity history remains in
  `nymlite-desktop/README.md`.
- **Screens** — Connect (route map, entry/exit cards, paced 7-stage connect
  progress with a client watchdog, session timer), Locations (Map/List views,
  search, Any/Residential/Datacenter class filter, staged draft + Apply,
  persisted collapsed regions/favorites/exit history/view mode/region marks),
  Settings (connection toggles, custom DNS, mixnet tuning, geo-exclusion,
  split tunneling with immediate Add/Remove and app thumbnails, account).
- **Shell** — tray show/hide + tray Connect/Disconnect, daemon auto-start on
  launch when inactive (opt out `NYMLITE_NO_DAEMON_AUTOSTART=1`), centered
  screen-optimal startup geometry, autostart Run value management.
- Lockdown mode (Phase 1b, Track B) is patched into the `nym-vpnd` core:
  `lockdown_mode` in the daemon config, exposed as
  `VpnServiceConfig.lockdown_mode` / `SetLockdownMode`, driven from the CLI
  with `nym-vpnc lockdown get/set on|off` (`off` is the offline recovery
  escape hatch). The CLI ships in the daemon payload and is accepted by
  the daemon only when run from the install directory next to
  `nym-vpnd.exe` (e.g. `%ProgramFiles%\NymLite\nym-vpnc.exe lockdown set
  off`, from an elevated shell) — a CLI copied elsewhere is rejected
  like any other client. With it on, the firewall blocks clearnet whenever the tunnel
  is down (disconnected, offline and error states), including after an
  explicit disconnect and from daemon cold start; it still allows only cached
  Nym API endpoints, and graceful service stop resets the firewall so no
  persistent boot-time WFP block is left behind. Known limitation: the
  WFP filters are session-scoped to the daemon process, so if
  `nym-vpnd` crashes or is killed while lockdown is on, its filters go
  away and clearnet is reachable until the service restarts (it is
  registered with restart-on-failure). Lockdown is fail-closed for
  tunnel/config failures, not for daemon-process death.
- **The bundled daemon is self-built.** `tools/daemon/build-payload.ps1`
  builds `nym-vpnd` and `nym-vpnc` from this repo's core and swaps them
  into the payload (all other files remain upstream-signed originals,
  verified against the committed manifest hashes and Authenticode
  signatures before swapping). There is no
  download fallback and the official Nym GUI app is never downloaded
  or installed. Because the self-built daemon carries no Authenticode
  certificate, upstream's certificate-serial IPC check is replaced in
  `nym-ipc` by fail-closed **install-location pinning**: the daemon
  only accepts RPCs from `NymLite.exe` or the shipped `nym-vpnc.exe`
  CLI sitting next to it in the (admin-writable, installer-enforced
  `%ProgramFiles%`) install directory.

### Deferred for v1

QR pairing, ticketbook purchase, light theme,
Linux/macOS, in-app updater. The upstream commands/types still exist in the
Rust backend, they are just not exposed in the new UI. (The SOCKS5 proxy
toggle *is* exposed in Settings.)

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

The upstream `make -f Windows.mk RELEASE=1` flow is **not usable in
this checkout**: its inputs (`wireguard/`, `nym-vpn-windows/`) were
trimmed when the base was imported (see `docs/patch-queue.md`).
Instead:

- `libwg.lib`/`winfw.lib` import libraries are generated by
  `nymlite-desktop/tools/daemon/make-import-libs.ps1` (CI runs this
  before building).
- The daemon payload is assembled end-to-end by
  `nymlite-desktop/tools/daemon/build-payload.ps1`, which builds
  `nym-vpnd.exe`/`nym-vpnc.exe` from `nym-vpn-core` and combines
  them with the hash- and Authenticode-verified ancillary files
  (wintun, winfw, split-tunnel driver) from the committed payload.
  Run it from `nymlite-desktop/`; see that directory's README.

### Daemon and CLI

```powershell
cd nym-vpn-core
cargo build -p nym-vpnd -p nym-vpnc --release
```

### Desktop app

```powershell
cd nymlite-desktop
cargo build --release -p nymlite-app
```

Produces `NymLite.exe` in the target `release` directory. See
`nymlite-desktop/README.md` for prerequisites (Rust, `protoc`, MinGW).

## Running

1. If the official `nym-vpnd` service is installed, the NSIS setup
   detects it and offers to replace its service registration with the
   bundled daemon (its files are left untouched); `--install-daemon`
   does the same replacement. Manually stopping/disabling it first is
   only needed if you keep the official daemon and skip the bundled
   one — note the official daemon will reject this unsigned client.
2. Install the locally built daemon the supported way: run the bundled
   payload installer (`NymLite.exe --install-daemon`, elevated), or use
   the NSIS setup, which does the same. The patched daemon does **not**
   skip client verification: it fail-closed accepts only a client whose
   executable is `NymLite.exe` (or the shipped `nym-vpnc.exe` CLI) next to
   `nym-vpnd.exe` in the (admin-writable) install directory —
   install-location pinning replaces
   upstream's certificate-serial check (see `nym-ipc` and
   `docs/patch-queue.md`). A hand-replaced binary in a user-writable
   directory will therefore be rejected by the daemon, by design.
   The daemon keeps its data directory (`%ProgramData%\nym-vpnd`), so
   an existing account/ticketbooks keep working.
3. Start `NymLite.exe` from the install directory.

Quick CLI check of the new flag:

```powershell
nym-vpnc gateway set --datacenter-exit on
nym-vpnc gateway get
```
