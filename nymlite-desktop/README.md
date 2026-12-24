# NymLite native desktop shell

Rust + egui rewrite of the NymLite desktop client. This workspace is separate
from the legacy Tauri app in `../nym-vpn-app`, which stays runnable (untouched)
until the owner's manual sign-off.

**Status: Cutover-ready — Phases 0–5 complete plus pre-cutover polish (Wave 4
step 2) and Wave 5.** The native shell now builds as **`NymLite.exe`** (owner
naming
decision; the Cargo package/lib target stays `nymlite-app`), with all Phases
0–5 complete and the pre-cutover polish round merged. Wave 5 gate in this
worktree: **187/187 unit tests green** at that gate; the current main-checkout
gate (Connect parity + polish + daemon auto-start + declutter/connect-progress
rounds, see below) is
**203/203 unit tests green**, `cargo fmt --check` clean, release build
produces `C:\ta-nymlite\release\NymLite.exe`. Earlier cutover gate: release
build `C:\ta-nymlite-w5\release\NymLite.exe` (8,911,872 bytes at the
cutover review-fix commit), and both
core uniffi checks are green. The shell talks to the system `nym-vpnd` service
over its named-pipe gRPC interface, renders the full Connect screen (route map,
route cards, timer, mode toggle, live status), the full Locations screen
(Map/List views, search and gateway-class filters, map pan/zoom/dots/details
rail, regions accordion, staged draft + Apply bar), Settings (all daemon-backed
connection/account settings plus lockdown mode and auto-connect) and Onboarding
(recovery phrase entry, create/sign-in links), and sends UI commands (connect,
disconnect, mode/location/settings/account operations) to the daemon over the
bridge command channel. The legacy Tauri app in `../nym-vpn-app` remains
runnable until the owner's manual sign-off; see Legacy retirement plan below.
Historical gate entries below were recorded before the binary rename and name
the then-current `nymlite-desktop.exe`; the same executable now builds as
`NymLite.exe`.

## Layout

```text
crates/nymlite-app/
  Cargo.toml
  build.rs                    bakes VPND_COMPAT_REQ from vpnd_compat.toml
  vpnd_compat.toml            required daemon version (>=2026.18.1)
  src/main.rs                 thin entry point / module declarations
  src/app.rs                  app state, screen router, top bar, bridge actions,
                              diagnostics (--bench / --idle / --trace)
  src/bridge.rs               background Tokio thread <-> nym-vpnd RPC client,
                              command channel + events
  src/status.rs               daemon/tunnel status mapping + tooltip text
  src/nodes.rs                node/tunnel/route helpers, exit rotation, locations
                              selection/filter/region/draft helpers, tests
  src/flags.rs                baked country flag atlas
  src/icons.rs                vector icon set
  src/map.rs                  Web Mercator projection, viewport clamp/zoom/pan/
                              fit/animate, country triangulation + hit-testing
  src/theme.rs                NymLite dark palette (from nym-vpn-app/styles.css)
  src/screens/                connect.rs, locations.rs, settings.rs,
                              onboarding.rs (all full)
  src/widgets/                reusable widget kit (badges, buttons, inputs,
                              lists, popovers, segmented, toggles, tooltips,
                              app_icon (Win32 exe thumbnails for split tunneling))
  src/assets/mod.rs
  src/assets/world_countries.rs   generated from Natural Earth 110m (see below)
  src/assets/flags_atlas.png      generated 64x64-tile flag atlas
  src/assets/flags_gen.rs         generated atlas metadata + PNG bytes
tools/gen-world-ne.mjs        regenerate world_countries.rs from Natural Earth
tools/gen-world-rs.mjs        older generator from the legacy TS asset
tools/gen-flags.py            regenerate flags_atlas.png / flags_gen.rs
```

The generated map asset comes from Natural Earth 110m admin-0 countries
(public domain), Web Mercator, cropped 84°N..72°S (Antarctica included,
1000 units wide). Regenerate with:

```powershell
node tools/gen-world-ne.mjs
```

## Build and run

Prerequisites: Windows with an MSVC Rust toolchain (≥ 1.85, edition 2024),
`protoc` on PATH (proto codegen in `nym-vpn-proto`), and MinGW `windres`
on PATH or `$WINDRES` set (release builds embed the exe icon and fail
without it). Build from the repo root checkout — `nymlite-desktop/`
depends on the sibling `nym-vpn-core/` crates via relative path deps, and
the first build needs network access for the `nymtech/nym` git
dependencies. This machine's local setup (optional):

```powershell
$env:CARGO_HOME = 'C:\ch'
$env:CARGO_TARGET_DIR = 'C:\ta-nymlite'   # keep C:\ta\release untouched
cargo test
cargo build --release
& 'C:\ta-nymlite\release\NymLite.exe'
```

Renderer: `eframe 0.32.3` + `egui 0.32` with the **glow** (OpenGL) backend,
`earcutr 0.4` for country triangulation. Upstream `egui 0.38.1` was tested
first but its panel/app API differs; 0.32.3 was chosen for the spike. The
`wgpu` backend was measured and rejected: on this machine its DX12 path left a
worker thread spinning at 100% CPU while idle and used ~213 MB working set
(versus 83-102 MB with glow, which idles at 0% CPU).

## Phase 0 gate results

Machine: this Windows desktop (165 Hz display), release build, 1280x800
window, whole app geometry (174 countries, 9,897 vertices, 9,062 triangles)
redrawn every frame.

| Metric | Result |
| --- | --- |
| Pan/zoom frame rate (`--bench`, 2.8x zoom, panning every frame) | 164.8 fps sustained, 165 frames/s; avg 6.07 ms, p95 6.25-6.30 ms, max 6.4-6.7 ms after the 1 s warm-up |
| Idle repaints (`--idle`) | 11 updates in the first 75 ms (font/viewport/scrollbar settle), then none until the harness's close wake at 6 s |
| Idle CPU | 0.00 ms over 4 s after startup |
| Idle memory | 83-102 MB working set, ~192-203 MB private |
| Launch to window handle | 17-45 ms over 4 runs |
| First egui update | 1-2 ms after `app::new` |
| Release exe | 4.74 MB (single binary, no WebView2) |
| Unit tests | 4/4: projection constants, zoom anchor, clamp, hit-tests for US/FR/AU/JP/KE |

Baseline for comparison: the legacy Tauri `NymLite.exe` used 53.9 MB working
set itself but also ran 12 `msedgewebview2.exe` processes (~770 MB working set
combined); `C:\ta\release` was 6 files / 22.4 MB with a 17.6 MB exe.

### Reproduce the measurements

```powershell
# sustained pan: prints per-second frame stats, exits by itself
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --bench 6

# idle: prints update timestamps/count, closes after N seconds; sample CPU
# externally with Get-Process while it runs
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --idle 6
```

`--bench` and `--idle` are spike diagnostics, not part of the app UI.

## Phase 1 gate results

Bridge design: `nym-vpnd-bridge` OS thread runs a current-thread Tokio runtime
and uses `nym_vpn_proto::rpc_client::RpcClient` (the same client crate the
legacy Tauri backend used). Per session it connects to the named pipe, fetches
`get_info`, `get_config`, `get_tunnel_state`, `get_account_state`, then
follows `listen_to_events`. Each event is forwarded to the UI over an
`mpsc` channel and wakes egui with `Context::request_repaint()`; there is no
polling timer in the UI. A dropped stream or a failed connection turns into a
`Down` state and the bridge reconnects after 2 s (the legacy
`VPND_RETRY_INTERVAL`), or immediately when Retry is clicked. The daemon
version is checked with semver against `vpnd_compat.toml` (`>=2026.18.1`),
baked in at compile time by `build.rs`.

Status mapping is ported from `nym-vpn-app/src/App.tsx` `statusInfo` and
`src/lib/errors.ts`:

| Daemon / tunnel | Tone | Label | Detail |
| --- | --- | --- | --- |
| No answer yet | warn | Starting… | Checking service (pulsing) |
| Pipe unreachable | err | Service offline | nym-vpnd is not reachable (+ Retry) |
| Pipe refused auth | err | Service refused | Authentication denied (+ Retry) |
| Version below requirement | warn | Version mismatch | Daemon {version} needs {requirement} |
| Connected | ok | Service connected | daemon v{version} · {network} |
| `Disconnected` | ok | Service connected | daemon v{version} · {network} |
| `Connecting`, retry 0 | warn | Connecting… | Establishing the tunnel · … (pulsing) |
| `Connecting`, retry > 0 | warn | Reconnecting… | Retry attempt N · … (pulsing) |
| `Disconnecting` | warn | Disconnecting… / Reconnecting… | Closing the tunnel · … (pulsing) |
| `Offline` | warn | Reconnecting… / Offline | Waiting for the network… / No network connection |
| `Error(reason)` | err | Connection failed | legacy `describeTunnelError` text · … |

Measured against the running `nym-vpnd` service (daemon
v2026.18.1, mainnet, existing account, tunnel already connected):

| Metric | Result |
| --- | --- |
| Live session (`--idle 9 --trace`) | pipe connected within the first frame (first update 2 ms after `app::new`); info/config/tunnel/account snapshot applied by the second update (~35 ms); top bar shows `Connected — Tunnel active · daemon v2026.18.1 · mainnet` |
| Idle repaints with bridge attached | 10 updates in the first 78 ms (startup settle + bridge snapshot), then none until the harness close at 9 s |
| Idle CPU with bridge attached | 0 ms over 4 s |
| Idle memory with bridge attached | 83.7 MB working set, 191.4 MB private |
| Release exe | 6.33 MB single binary (was 4.74 MB; +nym-vpn-proto/tonic/tokio) |
| Unit tests | 12/12: 4 map tests + 8 status tests (starting, down/refused, version mismatch, connected, connecting/retry, disconnecting actions, offline, error text) |

The pulsing status states (Starting…, Connecting…, Reconnecting…, Offline with
reconnect) request a repaint every 50 ms while active; settled states request
none. No daemon stop/restart was exercised during the gate because it needs
elevated service control; the down/refused/mismatch paths are covered by unit
tests and the Retry button just calls `Notify::notify_one` on the bridge.

Reproduce the live check:

```powershell
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --idle 9 --trace
```

`--trace` (or `NYMLITE_TRACE=1`) prints bridge connects/events and status
transitions to stdout.

## Phase 1b (Track B) gate results: lockdown mode

Small core patch in `nym-vpn-core`, no engine rebuild:

- New persisted `lockdown_mode` setting (`VpnServiceConfig` in
  `nym-vpn-lib-types`, `config/v17.rs`, older config versions default it to
  `false`), exposed over gRPC as `VpnServiceConfig.lockdown_mode = 39` and
  `SetLockdownMode`, and selectable from the CLI:
  `nym-vpnc lockdown get` / `nym-vpnc lockdown set on|off`.
- `TunnelSettings.lockdown_mode` with a `LockdownMode` diff field. Toggling it
  does not reconnect an active tunnel and is delivered immediately (not on the
  1 s settings throttle) so enabling lockdown and disconnecting straight away
  cannot leave an unprotected window.
- `DisconnectedState::enter`, `OfflineState::enter(reconnect=false)` and the
  explicit `Disconnect` while offline apply the existing blocked firewall
  policy when lockdown is on, allowing only cached resolved API endpoints;
  without cached endpoints it blocks everything and pauses API/discovery work.
  Switching lockdown off applies `reset_firewall_policy`, resumes networking
  and re-enables geo-location immediately (the offline recovery escape hatch).
- `OfflineState::enter(reconnect=true)` keeps its existing empty-endpoint
  block regardless of lockdown. `ErrorState` stays blocked independently of
  lockdown (pre-existing behaviour); its `BlockedPolicyParameters` helpers are
  now shared with the other states.
- `TunnelStateMachine::spawn` starts the firewall with
  `InitialFirewallState::Blocked(vec![])` when persisted lockdown is on, so a
  daemon (re)start under lockdown is blocked from process start until the
  state handlers replace the policy. `ConnectingState` then applies its
  normal policy (default DNS servers allowed, cached API endpoints if any) so
  Connect works from a cold-start block with no cached endpoints.
- Graceful shutdown in the desktop disconnected/offline/error handlers resets
  the firewall before the `Firewall` is dropped. Without this, dropping an
  active blocked policy makes winfw install persistent boot-time `BlockAll`
  filters and stop the machine's networking; after the reset, stopping the
  service leaves no persistent WFP objects (hard crashes still just drop
  session filters).

Core build/test results:

| Check | Result |
| --- | --- |
| `cargo build -p nym-vpnd -p nym-vpnc --release` | clean (no warnings/errors); `nym-vpnd.exe` 73,330,176 bytes SHA256 `CB407133...E21A7AB`, `nym-vpnc.exe` 9,314,816 bytes SHA256 `06A5A69A...5BC15B0` |
| `cargo fmt -- --check` (`nym-vpn-lib`, `nym-vpn-lib-types`, `nym-vpn-proto`, `nym-vpnd`, `nym-vpnc`) | clean |
| Core unit tests | `nym-vpn-lib` 127 passed (21 in `service::config`, including new `test_service_config_lockdown_mode_persists`), 1 ignored; `nym-vpn-lib-types` 23 passed; 150 total |
| Installed | rebuilt `nym-vpnd.exe` + `nym-vpnc.exe` in `C:\Program Files\NymLite` (previous binaries kept as `*.bak-*`), service Running as SYSTEM |

Live gate script `%TEMP%\opencode\nymlite-trackb-gate.ps1` (run elevated,
transcript in `trackb-gate.log`, 73/73 checks passed, `GATE_OK`):

| Scenario | Result |
| --- | --- |
| Baseline disconnected, lockdown off | clearnet `https://1.1.1.1` 301 in 109 ms; `api.ipify.org` 200, public IP 73.232.223.125 |
| `lockdown set on` while disconnected (fresh daemon, no cached endpoints) | CLI `on`, config `true`; clearnet curl exits 7 with HTTP 000 in 9 ms (WFP reject); hostname curl blocked; daemon RPC still answers `Disconnected` |
| `lockdown set off` while disconnected (escape hatch) | CLI `off`, config `false`; clearnet curl 301 in 118 ms |
| Connect with lockdown on (no cached endpoints) | reaches `Connected` in ~11 s; clearnet through tunnel, exit IP 50.118.225.214; lockdown remains on |
| Disconnect with lockdown on (cached API endpoints) | returns to `Disconnected`; clearnet curl exits 7 in 9 ms (stays blocked); RPC works; `lockdown set off` unblocks (301 in 104 ms) |
| Graceful `Stop-Service` while lockdown on (twice) | service stops and process exits; clearnet immediately open (301 in 96-98 ms), no persistent WFP block |
| Restart with persisted lockdown on | new PID, CLI/config still on; blocked from cold start (curl exit 7 in 10 ms before any connect) |
| Connect from cold-start block, no cached endpoints | reaches `Connected` in ~11 s (default DNS allowed by connecting policy); clearnet works, exit IP 185.246.188.219; disconnect blocks again; `lockdown set off` unblocks (301 in 100 ms) |
| Final state after gate | service Running (new binary), `Disconnected`, lockdown off, config `false`, clearnet open |

## Phase 2 gate results: module split, command bridge, widget kit, Connect

Bridge command channel: the UI sends `bridge::Command`s (connect, disconnect,
mode, entry/exit/class, LAN, IPv6, ad-blocking, conflict detection, bridge
mode, lockdown, auto-connect, gateway/recent lists, account refresh) over an
unbounded Tokio channel; the single `nym-vpnd-bridge` thread executes each
against its own `RpcClient` and returns `BridgeEvent::CommandResult { id,
command, result }`. No RPC runs on the UI thread. Offline commands are answered
with `Service offline` while the 2 s reconnect / Retry loop continues.

Connect screen (`src/screens/connect.rs`): route map framed on the entry/exit
markers (`view_for_points`, 240 ms camera ease), dashed gradient route arc
(flow animation while connected), overlapping-marker nudge, clickable entry/exit
pins and route cards with flags, class/Pinned/only badges, error banner, live
state dot/subtitle/timer (`hh:mm:ss` / `mm:ss` from normalized
`connectedAt`), Connect/Disconnect CTA with spinner, and WireGuard/Mixnet
segmented control. Top-bar Refresh implements legacy `refreshExit`: random
eligible country, skips current and countries used within 24 h, restores the
saved exit-class flags then sets the country exit, with a spinner and matching
notices. Repaints: 1 Hz timer only while connected on the visible Connect
screen; ~20 fps only for pulsing states/in-flight spinners; otherwise zero
steady repaints.

| Check | Result |
| --- | --- |
| `cargo test` | 42/42 passed (bridge 10, app 6, map 5, nodes 12, status 8, flags 1) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w1\release\nymlite-desktop.exe` 7,905,792 bytes |
| Idle (`--idle 8 --trace`, daemon attached, disconnected) | 46 updates, all startup + one-time 240 ms map framing; 0 further repaints until close; 0 ms CPU over 3 s after startup; 96.6 MB working set |
| Unit coverage | projection/framing, markers/routes/class badges, tunnel labels/dots/actions, duration/relative-time formatting, exit rotation skip/cooldown/random, status semantics, flag atlas decode, bridge queue/labels/retry |

Build/run in this worktree used `CARGO_TARGET_DIR='C:\ta-nymlite-w1'` from
`nymlite-desktop/`.

### Phase 2 manual checks (UI, no screenshots)

- Connect screen opens with the map framed to the configured entry/exit route;
  the dashed arc connects the entry (green) and exit (violet) pins; overlapping
  markers nudge apart; clicking a pin or route card opens Locations with that hop.
- Route cards show country flags, "Entry/Exit", "Change", city/gateway detail,
  and Pinned / Residential / Datacenter / "only" badges where applicable.
- State head shows dot tone/pulse, label, subtitle and (only while connected)
  clock timer in `mm:ss` / `h:mm:ss`; error state shows the danger banner with
  "Could not establish the tunnel." and legacy error text.
- Connect/Disconnect button changes start/stop style, label, spinner and
  disabled rules while commands are in flight; connecting/disconnecting/offline
  status dots pulse.
- WireGuard/Mixnet segmented toggle updates the daemon mode, reloads gateways
  for the new mode and swaps route summaries; the active mode highlights.
- Top bar left Refresh spins and changes to "Changing…", picks a fresh exit
  country (never current or used within 24 h), shows the success notice, and
  restores the class-filter flags; repeated clicks cycle through eligible
  countries until the cooldown warning appears.
- Top bar right status pill/tooltip and Retry work; while connected the timer
  ticks once per second only on the visible Connect screen, and any other screen
  or disconnected state idles at 0% CPU.

## Phase 3 gate results: Locations screen

`src/screens/locations.rs` ports `nym-vpn-app/src/screens/Locations.tsx`
onto the Phase 2 bridge and widget kit. Pure selection, region, filter and
draft logic lives in `src/nodes.rs` so it can be unit-tested without egui.

**Persistence deferral (accepted deviation):** disk persistence of the
Locations view mode, exit-class preference and client-region marks is deferred
to a later phase (legacy stored them in `localStorage`). Restarting the app
resets them: view mode returns to Map, class preference follows daemon config,
and client region marks are cleared. The staged draft is in-memory only too.

- **Page controls**: title/subtitle (Entry/Exit wording), right-aligned
  Map/List and Entry/Exit segmented toggles (hop rightmost), search field,
  Gateway class segmented filter
  (`Any`/`Residential`/`Datacenter`), `?` HelpTip with the legacy ASN/class
  text, Residential/Datacenter count chips over the unfiltered list, and an
  error banner with Retry when no gateway list is loaded.
- **Map view**: pan (drag), wheel zoom at cursor, double-click 1.8x zoom,
  keyboard `+`/`-`/`0`/arrows, Automatic/Random pills, legend, zoom/Fit HUD
  with percent readout, available-country highlighting, hover/selected
  country outlines, class-colored country dots sized by gateway count,
  loading/empty overlay with `Show all gateways`, and the persistent 380px
  details rail (`Explore locations` empty state, country panel with flag,
  whole-country pick, sub counts and close, region/gateway body, Apply bar).
- **List view**: full-width scrollable country rows with expand chevron,
  flag/name whole-country pick, Active/Staged badges, class-mix chips,
  filtered count, inline region/gateway detail cards and the Apply bar footer.
- **Regions**: gateways grouped by `location.region || city || "Other"`.
  Header click only expands/collapses (expanded by default); a separate
  target button stages the region. Exact US states (`US`, not `Other`, and
  every unfiltered gateway in the group has `location.region == name`) use
  the native daemon `Region` node. Every other region (non-US, city groups,
  `Other`) resolves at Apply to a random gateway from the region's filtered
  group (current class filter + search), pinned as a gateway with an
  in-memory `ClientRegionMark { gateway_id, country_code, region }`; an empty
  candidate list shows a warning notice and keeps the draft. While the active
  gateway matches the mark, the region header and gateway row both show
  Active.
- **Draft + Apply**: country/dot, gateway row, region target and
  Automatic/Random clicks only stage an in-memory `DraftState`; nothing is
  sent to the daemon until Apply. The Apply bar shows the legacy selection
  summary, Cancel, and Apply / Apply & reconnect (`connected`/`connecting`),
  and stays reachable in List view even when search/filter yields zero groups
  (empty state) while a draft is staged. Entry/Exit hop switches or clicking
  the already-active hop clear the draft; drafts survive Map↔List; dependent
  apply commands are sent one at a time (second only after the first succeeds,
  aborting the chain on the first error); a failed apply rolls back only the
  uncommitted portion(s) of the optimistic config (a command already accepted
  by the daemon stays until the authoritative config arrives) and keeps the
  draft. Rollback is skipped only when an authoritative daemon config event
  arrived while the request was in flight (an explicit config revision counter
  bumped solely in `apply_config`, including equal-valued configs), never for
  in-place optimistic UI mutations. While an apply is in flight the Gateway
  class control, hop switch, mode change and cross-screen hop jump are blocked
  (hop/mode clicks surface a notice); bridge session reset restores in-flight
  config and keeps the draft. Exit commands follow legacy order: explicit
  gateway/random = node first then `SetExitClass(Any)`; automatic/country/region
  = saved class first then node. Class changes are browse-only while the exit
  is pinned or random. Nothing is persisted to disk this phase (view mode,
  draft, exit-class preference and client region marks are in-memory only; see
  the persistence deferral note above).
- **Repaints / pulse deviation**: no timers or continuous animations on
  Locations. The spinner schedules a 50 ms repaint only while the gateway list
  is loading; dots use a static current ring instead of the legacy CSS-style
  infinite ping. The legacy active-connection pulse is also omitted: the only
  existing 1 Hz repaint driver runs on the visible Connect screen, and adding a
  timer here would introduce steady repaint pressure. Otherwise the screen
  repaints only on input or bridge events.
- **Derivation cache**: country groups, filtered gateway indices, class counts
  and country-name lookups are cached by gateway-list generation, mode, hop,
  class preference and normalized query; gateways are borrowed by index rather
  than cloned per frame. A gateway-list `CommandResult` bumps the generation
  and a production-path test drives the real `handle_command_result`/bridge
  event seam to assert the replaced list re-derives new country groups.

| Check | Result |
| --- | --- |
| `cargo test` (pre-merge Phase 3 chain) | 66/66 passed (bridge 10, app 6, map 5, nodes 19, status 8, flags 1, locations 16, popovers 1) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w2\release\nymlite-desktop.exe` 8,415,744 bytes |
| Unit coverage | selection keys/conversions, region grouping + US-state native detection (including Other/city fallback and mixed groups), class rules/search/filter/counts, dot class/size, draft staging/liveness, sequential apply command ordering + abort on first failure, per-portion rollback on partial success, class toggle during in-flight apply (both fail -> exit reverts + draft stays live), authoritative config revision bump blocks rollback (different and equal values), hop switch blocked during in-flight apply with notice and `applying` kept in sync, client region mark lifecycle (including pin success + class failure), browse-only class filter, bridge reset rollback, derivation cache reuse/invalidation plus production-path gateway-list CommandResult refresh, empty-state Apply bar actions, HelpTip hover/focus/real pointer click (open, second click closes) and Escape/outside-click dismissal while pinned |
| Idle repaint policy | no steady repaint: Locations has no timer/animation; only `loadingBlock` schedules 50 ms repaints, otherwise input/bridge events only; active-connection dot pulse is a documented visual deviation |

Build/test in this worktree used `CARGO_HOME='C:\ch'` and
`CARGO_TARGET_DIR='C:\ta-nymlite-w2'` from `nymlite-desktop/`.

### Phase 3 manual checks (UI, no screenshots)

- Top bar Locations opens with Map selected, Exit hop default, search/class
  controls, count chips and help tip; Map↔List and Entry↔Exit toggles update
  the subtitle/selected states; clicking the already-active hop clears a
  staged draft; a draft survives Map↔List; the `?` help tip opens on hover,
  keyboard focus (Tab) and click, pins on click, closes on a second click or
  Escape, and closes on an outside click even while pinned.
- Search by country name/code, city, region, gateway id/name or ASN filters
  countries and gateway rows; class filter hides Unknown gateways under
  Residential/Datacenter; counts stay unfiltered; clearing filters from the
  empty-state button resets search and class to Any.
- Map: drag pans, wheel zooms at cursor, double-click zooms 1.8x, `+`/`-`/
  `0`/arrows work, zoom controls disable at limits, hover highlights
  available countries, clicking a highlighted country or dot opens the rail
  panel and stages the country, Automatic/Random pills stage and clear their
  active state, Esc closes the rail panel (and list row detail in List view).
- Rail/list regions: clicking a region header only collapses/expands; the
  target button stages the region; US states apply as native Region nodes;
  non-US/city/Other regions pick a random filtered gateway at Apply and show
  Active on both region header and pinned gateway row while active; applying
  a region with no matching filtered gateways warns and keeps the draft.
- Apply bar appears only with a draft; Cancel clears it; disconnected shows
  Apply, connected/connecting shows Apply & reconnect; Apply sends the
  expected command order one command at a time (a failed first command aborts
  before the second is sent), success clears the draft and updates
  Active/Staged state, failure shows a danger notice, restores the previous
  selection unless a newer daemon config event arrived, and keeps the draft;
  in List view with zero search/filter results the Apply bar stays visible so
  Cancel/Apply/Apply & reconnect remain reachable; class filter changes do not
  touch daemon flags while a gateway/random exit is active (browse-only) and
  do while automatic/country/region.
- No disk persistence this phase: restarting the app resets view mode to Map,
  exit-class preference to daemon config, and client region marks to none;
  the active-connection dot keeps its static ring (pulse omitted to avoid idle
  repaint); idle CPU remains 0% with no loading overlay.

## Phase 4 gate results: Settings and Onboarding

Bridge additions keep the ordered command channel, 10 s per-RPC timeout,
snapshot-failure teardown and reconnect/Retry loop; no RPC runs on the UI
thread. New additive commands: `AddAccount`, `ForgetAccount`,
`GetAccountState`, `GetAccountId`, `GetAccountSummary`, `GetAccountLinks`;
existing `SetMode`, `SetExitClass`, `SetAllowLan`, `SetDisableIpv6`,
`SetEnableAdBlocking`, `SetEnableConflictDetection`, `SetBridgeMode`,
`SetLockdownMode` and `SetAutoConnect` now drive the Settings screen.

Settings (`src/screens/settings.rs`), ported from legacy `Settings.tsx`:

- Connection: VPN mode (WireGuard / Mixnet), Default exit class
  (Any / Residential / Datacenter, with the legacy pinned/random override
  note), Allow LAN, Enable IPv6 (inverted from daemon `disable_ipv6`), Ad
  blocking, Conflict detection, Bridge mode (Off / Auto / On), Lockdown mode
  and Auto-connect. Each row has a label, description and tooltip; updates are
  optimistic like legacy and roll back to the previous value (with a danger
  notice) when the RPC fails; daemon config events stay authoritative.
- Account: Status badge (legacy labels/tones) and plan description, Refresh
  (disables while its RPCs are in flight; no spinner button state; calls
  `refresh_account_state(true)` then reloads details), Account ID with Copy
  (1.5 s "Copied" feedback, falls back to `summary.account_addr`), Traffic
  (`X GB used of Y GB` / unavailable text) and Forget device with
  Confirm/Cancel. Forgetting returns the app to Onboarding via the daemon
  `LoggedOut` state.
- About: NymLite app version (compile-time `CARGO_PKG_VERSION`; not
  daemon-backed), daemon version/network, GPLv3 blurb.

Onboarding (`src/screens/onboarding.rs`), ported from legacy `Onboarding.tsx`,
is shown while the daemon reports `AccountControllerState::LoggedOut`: 24-word
recovery phrase textarea with `n / 24 words` counter, Add account button with
spinner, friendly error banner, Ctrl/Cmd+Enter submit, and Create an account /
Sign in links loaded from `get_account_links` (`"en"` locale). External links
open in the system browser via `shell::external::open_external`; link fetch
failure hides the links like legacy.

Secret handling guarantee:

- The phrase lives only in the ephemeral `MnemonicInput` editor buffer while
  typing; `Drop` zeroizes it. `MnemonicInput` `Debug` is redacted.
- On submit, `take_words()` normalizes whitespace (`words.join(' ')`, legacy
  `addAccount`) and zeroizes the raw editor buffer (including its backing
  allocation) before returning. The normalized phrase moves into
  `SecretMnemonic` (redacted `Debug`, zeroize-on-drop) inside
  `Command::AddAccount`; app state retains only the busy/pending request id,
  never the phrase string.
- The bridge forwards the phrase only to the daemon's `store_account` RPC.
  The isolated `nym-vpn-core` changes keep `StoreAccountRequest` a plain
  uniffi-derived enum with move semantics (no custom `Drop`, so
  `uniffi-bindings` builds compile without E0509) and add a non-uniffi
  `ZeroizingStoreAccountRequest` wrapper used on the RPC path; its `Drop`
  zeroizes the mnemonic on queued/cancelled paths. The generated
  `proto::StoreAccountRequest` also zeroizes its mnemonic in `Drop`, and
  conversions hand ownership over with `std::mem::take` so the proto drop path
  covers completion, failure, timeout/cancellation and panic. The daemon's
  inbound tonic path and client command sender also wrap the request so queue
  cancellation zeroizes. Tests verify drop zeroization from the allocator
  deallocation path (not only a direct helper call), and the timeout test
  records that cancelling the hung `store_account` future drops it while no
  phrase appears in events or traces. Residual caveat: tonic/transport
  internal serialized buffers created after the proto handoff are outside
  NymLite/core control and are not claimed zeroized. Bridge traces log only
  the command label (`Add account`), command results carry no payload
  (`CommandOutput::Unit`), and nothing is written to disk or logs by the UI.
- Store-account errors use a closed set: known daemon account codes from
  `account_error_code` (invalid mnemonic/secret, existing account, offline,
  etc.), `account-rpc-failed`, and the timeout code pass through; every unknown
  raw string is remapped to `account-rpc-failed`. Raw RPC error text never
  reaches bridge traces, events, notices or onboarding errors, and the UI
  sanitizes Add account results before its `--trace` print as well. Daemon
  account errors map to fixed friendly text (`friendly_account_error`), and
  every `Add account` result routes through that onboarding error path even if
  a `Daemon(Down)` event cleared pending state first. Internal settings errors
  map to fixed `"Something went wrong."` text without daemon details.
- Intentional deviation from legacy: the editor is cleared after a failed Add
  account (legacy kept the typed phrase); the error banner guides re-entry.
  Follow-up (pre-existing legacy behavior, not changed in Phase 4): the generic
  `friendly_error` fallback for non-account commands can echo arbitrary error
  strings. Tests assert the editor buffer and backing allocation are zeroized,
  `Debug` is redacted, bridge events/traces never contain the test phrase, and
  raw daemon/add-account error details are never echoed.

| Check | Result |
| --- | --- |
| `cargo test` (pre-merge Phase 4 chain) | 75/75 passed (bridge 19, app 17, map 5, nodes 12, status 8, flags 1, onboarding 6, settings 7) |
| `cargo fmt --check` | clean |
| Core checks/tests | `cargo check -p nym-vpn-lib-types --features uniffi-bindings`, `cargo check -p nym-vpn-lib-uniffi` and `cargo check -p nym-vpnd` clean; `cargo test -p nym-vpn-lib-types --features nym-type-conversions,uniffi-bindings`: 37 passed; `cargo test -p nym-vpn-proto --features conversions`: 3 passed (plain `cargo test` without those features runs 28 and 2 because the extra tests are feature-gated) |
| `cargo build --release` | clean; `C:\ta-nymlite-w3\release\nymlite-desktop.exe` 8,434,688 bytes |
| Idle (`--idle 6 --trace`, daemon attached, disconnected) | 47 updates total: startup + one-time config/gateway snapshot, then no steady repaints until close |
| Live lockdown + auto-connect bridge trace (running `nym-vpnd` v2026.18.1, Disconnected) | `Command::SetLockdownMode(true)` -> ok and `nym-vpnc lockdown get` = on; `SetAutoConnect(true)` -> ok and `nym-vpnc auto-connect get` = on; then both `false` -> ok and CLI = off/off; daemon left Disconnected, lockdown off, auto-connect off (no service stop/start/install) |
| Unit coverage | account/settings RPC mapping, add-account phrase containment, redacted secret/command debug, known fixed account error codes pass through / unknown errors sanitized before traces/events/UI trace, add-account timeout cancellation drops request without phrase leakage, Add account error routing after `Daemon(Down)`, closed-set/UI known-code mapping, account-details request tracking/failure retry/offline guard, config-event exit-class preference preservation, bridge-reset transient-state clearing, onboarding busy-only repaint, backing-allocation zeroization on express zeroize and Drop (allocator watch), uniffi move-semantics compile test, proto Drop zeroization, fixed internal error text, live-toggle semantics + rollback for lockdown/auto-connect/LAN/IPv6/ad-block/conflict/bridge/exit-class, onboarding normalization/zeroization, settings labels/traffic/subscription/daemon formatting |

Build/test in this worktree used `CARGO_HOME='C:\ch'` and
`CARGO_TARGET_DIR='C:\ta-nymlite-w3'` from `nymlite-desktop/`.

### Phase 4 manual checks (UI, no screenshots)

- Settings Connection card lists every row in legacy order plus Lockdown mode
  and Auto-connect; toggling each updates the daemon config (no reconnect) and
  a forced RPC failure rolls the toggle back with a danger notice.
- Lockdown / Auto-connect switches work live and can be confirmed with
  `nym-vpnc lockdown get` and `nym-vpnc auto-connect get`.
- VPN mode and Bridge mode segmented controls update daemon state; Default
  exit class updates the daemon flags for automatic/country/region exits and
  shows "Currently overridden by a pinned or random exit." for random/pinned.
- Account card shows status badge/plan text, Refresh disables while working
  and reloads details, Copy shows "Copied" for ~1.5 s, Traffic formats GB values, and
  Forget requires Confirm/Cancel before returning to Onboarding.
- Onboarding appears when the daemon has no stored account; word counter and
  "A recovery phrase usually has 24 words." hint track input; Add account is
  disabled while empty/busy; invalid phrases show the friendly error without
  echoing the phrase; create/sign-in links appear from the daemon and open in
  the system browser when clicked.
- About card shows app version, daemon version/network and the GPLv3 blurb.

## Merged Wave 2 gate results (Phase 3 + Phase 4)

Both chains are merged into `nymlite/native-shell`. This tree keeps Phase 3's
Locations sections and Phase 4's Settings/Onboarding sections, keeps all
review-fix documentation above, and unifies exit-class selection on the
revision-guarded `screens::locations::set_exit_class` path (Settings'
`select_exit_class` delegates to it). `apply_config` treats an in-flight
pending class change from that shared path as a pending ExitClass change when
deciding whether to adopt daemon class flags. Pending class rollback captures
and restores the saved `exit_class_pref` (not flags-derived class), and class
changes are serialized with both a pending class RPC and an in-flight
location apply.

| Check | Result |
| --- | --- |
| `cargo test` (merged + follow-up) | 106/106 passed (bridge 19, app 20, map 5, nodes 19, status 8, flags 1, locations 20, popovers 1, onboarding 6, settings 7) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w2\release\nymlite-desktop.exe` 8,766,976 bytes |
| Core checks/tests | `cargo check -p nym-vpn-lib-types --features uniffi-bindings`, `cargo check -p nym-vpn-lib-uniffi` and `cargo check -p nym-vpnd` clean; `cargo test -p nym-vpn-lib-types --features nym-type-conversions,uniffi-bindings`: 37 passed; `cargo test -p nym-vpn-proto --features conversions`: 3 passed (plain `cargo test` without those features runs 28 and 2 because the extra tests are feature-gated) |

Reconciliation: 66 (Phase 3 chain) + 75 (Phase 4 chain) = 141, minus 42
shared tests already present on both sides (bridge 10, app 6, map 5, nodes 12,
status 8, flags 1) = 99 merged tests. No test was dropped; the overlapping
exit-class behavior from both suites now runs through the single unified
implementation. The integration follow-up adds 7 tests (4 locations, 3 app)
for saved-pref rollback, cross-phase class serialization, delegation
browse-only behavior, config-event pending-class tracking, and bridge-reset
class restoration = 106.

Build/test in this merged worktree used `CARGO_HOME='C:\ch'` and
`CARGO_TARGET_DIR='C:\ta-nymlite-w2'` from `nymlite-desktop/`.

## Manual check list

Phase 0 map checks:

- Drag pans, wheel zooms at the cursor, double-click zooms 1.8x, `+`/`-`/`0`
  and arrow keys work; zoom is clamped to 0.5x..2x per wheel event and at
  most 10x deep (100 map units visible).
- Hovering a country highlights its fill and outline and shows a name tooltip;
  clicking selects it; `Esc` clears the selection.
- Clicking a country row in the side list frames it with a 240 ms eased camera
  move; the "2k rows" toggle swaps the 174 real rows for 2,000 synthetic rows
  (both go through `ScrollArea::show_rows`).
- "Animate" forces continuous repaint so live CPU/fps can be read; with it off
  and the mouse still, CPU drops to zero.
- Map, list, top bar and status bar are arranged with egui panels; no HUD
  overlaps the map stage.

Phase 1 bridge checks (still open):

- Top bar right side: coloured status dot, label, hover tooltip with full
  detail, Retry link when the daemon is unreachable.
- With the tunnel connected the pill reads "Connected" (green, steady); toggle
  the tunnel from the legacy client or NymVPN CLI and watch it transition
  through Connecting/Disconnecting to Service connected.
- Stop the `nym-vpnd` service (elevated `Stop-Service nym-vpnd`): the pill
  should switch to "Service offline" with a Retry link, then recover on its own
  within 2 s of starting the service again.
- View controls (Fit / − / + / zoom readout) and the Hover a country label sit
  left of the status pill; spike diagnostics (List, 2k rows, Animate, update
  and frame-time readouts) moved to the bottom status bar.

## Phase 5 Windows shell (review fixes)

`shell/` owns the Windows lifecycle: hidden tray/message window, state-aware
tray menu, close-to-tray, single-instance mutex, physical-pixel window
geometry persistence/clamping, `HKCU\...\Run` autostart, rotating log,
balloon notifications, strict `https://` external links and the startup error
screen. `app.rs` keeps only marked `Phase 5 hook` points.

Review-fix notes:

- The main window is created hidden (no white flash), restored geometry and
  the dark DWM title bar are applied, and then the window is shown once
  startup is `Ready` **or** whenever startup `Failed` so Retry/Quit are always
  reachable. There is no default start-in-tray mode.
- Tray menu models are cached in the shell and rebuilt/locked only when
  tunnel state, busy flag, VPN mode or status label changes. Connect/Disconnect
  dispatch recomputes `power_action` at dispatch time, so a menu opened before
  a state change cannot send a stale action.
- Window geometry is persisted in physical virtual-desktop pixels (outer
  top-left `x`/`y` + physical client `width`/`height`) and compared against
  physical monitor work areas; size limits are converted with the target
  monitor's DPI. Mixed-DPI multi-monitor layouts therefore share one coordinate
  space. Crossing DPI changes only the non-client frame insets: the outer size
  is recomputed with `outer_size_for_client` so the client size stays intact,
  while the client origin can shift by the inset delta because saved `x`/`y`
  remain the outer top-left.
- `TrackPopupMenuEx` runs a modal message loop on the UI thread while the tray
  menu is open, so egui frames/animations pause until it is dismissed
  (standard Win32 tray-menu behavior). The hidden owner is given foreground
  rights before the menu and a `WM_NULL` is posted afterwards so clicking
  elsewhere dismisses it reliably.
- Quit (`Quit (disconnect)`) waits for an in-flight connect/disconnect command
  to settle, treats `Offline`/missing tunnel state as potentially active and
  sends Disconnect unless the daemon is gone and the tunnel is already
  `Disconnected`; it finishes when disconnected or after the bounded grace
  timeout. The busy-connect wait is bounded too: `begin_quit` arms a 12 s
  deadline (bridge 10 s per-RPC timeout + 2 s UI handoff margin), after which
  a still-busy connect forces Finish; sending Disconnect switches to the
  existing 2.5 s disconnect-hang deadline. When Finish is forced from a wedged
  `busy_connect`, the shell sends one best-effort fire-and-forget Disconnect
  (bypassing the app's busy guard, without changing busy/pending state or
  extending the quit wait) before closing. Residual risk: if the bridge thread
  itself is still blocked inside the wedged connect RPC, that queued Disconnect
  may not be delivered before the process exits, so the daemon could still
  complete the connect after NymLite closes; the forced finish is still bounded
  and never hangs the UI.
- `Launch with Windows` compares the stored Run command to
  `launch_command(current_exe)` case-insensitively (and slash-normalized);
  the cutover pair `nymlite-desktop.exe` / `NymLite.exe` are accepted as
  same-directory aliases and reported which matched, while a moved/stale
  path reads as disabled until toggled on again. Cutover complete: every WRITE
  stores the final `NymLite.exe` command when that sibling exists (even when
  toggled from a legacy-named exe in the same directory; without the sibling
  the current executable path is written so autostart never targets a missing
  file). On startup the shell auto-upgrades a stored legacy same-directory
  `nymlite-desktop.exe` Run value to `NymLite.exe` when the sibling exists,
  logs the upgrade and updates the toggle state; if the sibling is missing the
  dual-name read still reports enabled-with-note. Legacy
  `tauri_plugin_autostart` Run values are never deleted.
- Release builds fail if `windres` cannot produce the executable icon
  resource; dev/test (`PROFILE == "debug"`) builds only warn, while release and
  custom profiles fail hard (`PROFILE != "debug"`). File logging serializes
  append/rotate with a process-wide mutex, caps total log storage at
  `2 * MAX_LOG_BYTES`, and the panic hook uses `try_lock` so a panic inside
  logging drops the line instead of deadlocking on the append lock.

### Pre-cutover polish (Wave 4 step 1)

- **Mixed-DPI restore (`WM_DPICHANGED`)**: persisted geometry is physical
  pixels (outer top-left `x`/`y` plus physical client `width`/`height`), while
  winit's `WM_DPICHANGED` handler preserves the logical size and therefore
  rescales the physical client rect on a cross-DPI restore. The shell defers a
  one-shot settle check to the frame after the initial `SetWindowPos`; for a
  normal restore, if the window DPI or physical client size changed, it
  re-applies the intended physical client geometry at the new monitor's DPI
  using `outer_size_for_client` (client size preserved across the transition;
  only frame insets change, and the client origin can shift by the inset delta
  because `x`/`y` remain the outer top-left). Maximized restores are skipped by
  the settle check when either the saved state or live `IsZoomed` is maximized,
  because a maximized window's client rect is the monitor work area rather than
  the saved normal bounds; only non-maximized DPI/size mismatches are corrected.
  After that settle frame it stops: no per-frame DPI work and no polling.
  Residual risk: this is a deferred one-shot correction rather than a custom
  window-proc subclass; if Windows delivers `WM_DPICHANGED` asynchronously
  after that settle frame (e.g. a late display-topology/DPI change), winit can
  still rescale once and the user may need to resize/reopen. A subclass
  override of the suggested rect is the follow-up if field testing shows that
  case.
- **Tray menu snapshot**: removed the unused `TrayMenuCache.model` field;
  `MENU_SNAPSHOT` locking now recovers from poisoning by replacing the stored
  model and clearing the poison flag (same recovery style as the action queue).
- **External URLs**: conservative policy rejects any dotted host label that
  starts `0x`/`0X` or has a leading zero followed by another digit, including
  ordinary-looking alphabetic labels such as `01.example` / `001.example`, not
  only numeric-only hosts. This intentionally over-rejects some syntactically
  valid hostnames so WHATWG URL parsers cannot reinterpret hex/octal IPv4 forms
  (`0x7f.0.0.1`, `0177.1`); labels such as `0.example`, `dev-01.example` and
  `example.123` stay valid.
- **First-frame show race**: native `ShowWindow` for tray/second-instance show
  actions is gated behind a first-paint flag (`FirstPaintGate`), so a request
  arriving in the first Ready frame cannot show the window before paint; the
  viewport `Visible(true)` command path is kept and the deferred native show
  runs once on the next frame. If the window is hidden to tray before that
  first paint, `hide_window` cancels the pending native show so it cannot
  appear later.

| Check | Result |
| --- | --- |
| `cargo test` | 162/162 passed (154 baseline + 8 regression tests: dpi rescale, busy-connect deadline, in-flight finish path, disconnect deadline phase, first-paint gate, logger panic try_lock, tray poison recovery, autostart casing/alias) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w5\release\NymLite.exe` |
| New regression tests | `shell::window_state::tests::client_size_is_preserved_across_dpi_via_frame_insets_roundtrip` (renamed in cutover review fixes), `shell::tests::quit_busy_connect_is_bounded_and_forces_finish`, `shell::tests::quit_in_flight_connect_finishing_before_deadline_disconnects_cleanly`, `shell::tests::quit_disconnect_deadline_is_not_preempted_by_busy_phase`, `shell::tests::native_show_is_deferred_until_first_paint`, `shell::logger::tests::panic_hook_drops_line_instead_of_deadlocking_when_append_lock_held`, `shell::tray::tests::poisoned_menu_snapshot_recovers_and_rebuilds_once`, `shell::autostart::tests::casing_variants_read_enabled_and_stale_path_reads_disabled`; hex/octal URL cases added to `shell::external::tests::rejects_whitespace_controls_userinfo_bad_hosts_and_ports` |

Build/test in this worktree used `CARGO_HOME='C:\ch'` and
`CARGO_TARGET_DIR='C:\ta-nymlite-w5'` from `nymlite-desktop/`.

Phase 5 manual checks (no screenshots; use the release binary):

1. **First launch / no flash** — Launch normally (and via a Run-key sign-in
   simulation): the window appears with the `NymLite` title, dark title bar and
   no white startup flash; a tray icon is present. Launch with
   `NYMLITE_SIMULATE_STARTUP_FAILURE=1`: the **startup error screen is visible**
   with Retry/Quit. Choose Retry to finish startup normally; relaunch with the
   env var and choose Quit to exit cleanly.
2. **Second launch during startup failure** — Launch instance A with
   `NYMLITE_SIMULATE_STARTUP_FAILURE=1` (error screen shown). Launch instance B
   normally; B exits quickly, no second tray icon appears, and A's visible
   error screen is raised/focused. Then Retry A and confirm normal operation.
3. **Tray behavior and menu stall** — Verify icon/tooltip/menu; open the menu
   and confirm animations pause while it is open and resume when dismissed
   (Escape, clicking elsewhere, or choosing an item). Confirm `Connect` /
   `Disconnect` switch with state, are disabled while busy/disconnecting, and
   a menu opened while Disconnected then followed by an external state change
   does not fire the stale action. Confirm navigation items open the right
   screen and `Quit (disconnect)` exits. Restart `explorer.exe` in a test
   session and confirm the icon returns via `TaskbarCreated`.
4. **Close-to-tray and hint retry** — First close hides the window, keeps the
   process/tray alive, and shows the `NymLite is still running` balloon; only
   then does `shell-state.ini` record `tray_hint_shown=1`. If balloon delivery
   fails (e.g. focus assist/notifications blocked), confirm the flag stays 0
   and the hint is retried on the next close.
5. **Reopen** — With hidden/minimized, click the tray icon, double-click,
   choose `Show/Hide`, or launch a second instance; the window returns,
   unminimizes if needed, and is raised/focused. Navigation actions land on the
   chosen screen.
6. **Quit semantics** — With an active tunnel, `Quit (disconnect)` sends
   Disconnect, waits for `Disconnected` (or ~2.5 s timeout), then exits. While
   Offline, Quit still attempts Disconnect rather than exiting blindly. Start a
   Connect and immediately choose Quit from the tray; confirm the app waits
   for the in-flight command to settle, disconnects if needed, then exits. If
   the connect command is wedged past the bounded deadline, confirm the app
   still exits at the deadline after queueing one best-effort Disconnect (it
   may not be delivered if the bridge thread is still blocked; see residual
   risk above).
7. **Autostart and stale Run command** — Toggle `Launch with Windows` on;
   `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v NymLite`
   holds the quoted current-exe command; toggle off removes it. Simulate a
   moved executable (or inspect a Run value pointing at the old path) and
   confirm Settings shows the toggle off; toggling on rewrites it. Confirm any
   legacy `tauri_plugin_autostart` Run value is left untouched.
8. **Toasts** — Connect/disconnect produce `NymLite connected` / `NymLite
   disconnected` once; Error shows friendly failure text; Offline shows the
   warning; first observed state and transient Connecting/Disconnecting stay
   silent. When the tunnel state disappears and later returns, the next state
   is treated as a fresh silent first observation (not a stale transition).
9. **Window restore incl. mixed-DPI multi-monitor** — Move/resize on a
   100%-scaled monitor and on a 150%/200%-scaled secondary monitor, wait ~1 s
   or quit, and inspect `shell-state.ini` (values are physical pixels).
   Relaunch on each monitor layout and confirm the window restores at the same
   physical position/size, maximizes/unmaximizes with the last normal bounds,
   and clamps onto a visible work area after unplugging a monitor or moving to
   a smaller display. On a mixed-DPI dual-monitor desktop, drag the window
   across both monitors, close-to-tray, reopen, quit, and relaunch; confirm
   clamping never treats the window as off-screen and sizes stay within the
   per-monitor minimum/maximum.
10. **Links / logs / icon** — Onboarding links open only strict `https://`
    URLs in the default browser; malformed numeric hosts like
    `https://127.1/` are rejected with safe text. Confirm
    `%APPDATA%\NymLite\logs\nymlite.log` rotates within the
    `2 * MAX_LOG_BYTES` total cap and contains no secrets/search queries, and
    Explorer/taskbar/Alt-Tab show the multi-size icon. Release builds must fail
    if `windres` is unavailable.

## Cutover (Wave 4 step 2): NymLite.exe, runtime confirmation, performance sign-off

### Binary rename and name-keyed updates

- Owner decision: the native shell executable is **`NymLite.exe`**. The Cargo
  package/lib remains `nymlite-app`; `crates/nymlite-app/Cargo.toml` sets
  `[[bin]] name = "NymLite"`, `path = "src/main.rs"`.
- Icon embedding (`build.rs`) uses `cargo:rustc-link-arg-bins=...`, which still
  applies to the renamed bin target. Verified in the release PE: the `.rsrc`
  resource directory contains `RT_ICON` (type `0x000003`) with 6 icon entries,
  and Explorer-style `ExtractAssociatedIcon` returns a 32x32 icon. Release builds
  still fail hard if `windres` cannot produce the resource.
- Single-instance mutex: explicit, binary-name-independent prefix
  `Local\NymLite.SingleInstance.` plus the normalized path hash (case/slash
  normalized). During the cutover each process also claims the same-directory
  mutex name for the other cutover filename (`nymlite-desktop.exe` /
  `NymLite.exe`), so old+new binaries in one directory exclude each other and
  focus the existing instance, while separate directories/worktrees stay
  independent. Caveat for separate directories: old+new binaries do not exclude
  each other, share `%APPDATA%\NymLite` shell state/logs and the same `NymLite`
  Run value, and can both run with two tray icons.
- Tray/shell constants are already binary-name independent (`NymLiteShellWindow`,
  `WM_APP_REOPEN`, `WM_APP_TRAY`) and unchanged.
- Autostart: writes always store the quoted final `NymLite.exe` command when
  that sibling exists (a legacy-named exe is canonicalized to its `NymLite.exe`
  sibling; without the sibling the current exe path is written). On startup a
  stored legacy same-directory `nymlite-desktop.exe` entry is auto-upgraded to
  `NymLite.exe` when the sibling exists and the upgrade is logged; if the
  sibling is missing, reads still accept the legacy entry as
  `enabled (legacy nymlite-desktop.exe entry; toggle to rewrite as NymLite.exe)`.
  Legacy `tauri_plugin_autostart` values remain untouched.
- State/log directory stays `%APPDATA%\NymLite` (`shell-state.ini`,
  `logs\nymlite.log`), confirmed unchanged.
- Build/test commands for this cutover used `CARGO_HOME='C:\ch'` and
  `CARGO_TARGET_DIR='C:\ta-nymlite-w5'` from `nymlite-desktop/`; the release
  output is `C:\ta-nymlite-w5\release\NymLite.exe`.

### Runtime confirmation (no Node/npm/Vite/Tauri/WebView2)

| Check | Evidence |
| --- | --- |
| `cargo tree -p nymlite-app --locked` | 616-line dependency tree; zero matches (case-insensitive) for `tauri`, `webview`, `wry`, or `node`. Direct deps are `earcutr`, `eframe`/`egui` (glow OpenGL), `png`, `raw-window-handle`, `rust_iso3166`, `semver`, `tokio`, `tokio-stream`, `windows-sys`, `zeroize`, `nym-vpn-lib-types`, `nym-vpn-proto`. |
| Binary string scan (`NymLite.exe`, ASCII + UTF-16) | `WebView2`: 0 / 0; `msedgewebview2`: 0 / 0; `wry`: 0 / 0; `tauri`: 0 / 0; `node.exe`: 0 / 0; `vite`: 0 / 0. (An incidental ASCII `nPM` substring in UI key-name data is not npm tooling; no Node runtime is present.) |
| PE import table (`objdump -p`) | Only expected Windows/system DLLs: `kernel32.dll`, `ntdll.dll`, `shlwapi.dll`, `shell32.dll`, `user32.dll`, `dwmapi.dll`, `advapi32.dll`, `gdi32.dll`, `ole32.dll`, `bcryptprimitives.dll`, `imm32.dll`, `uxtheme.dll`, `OPENGL32.dll`, API-set `api-ms-win-*` shims, and the MSVC CRT (`VCRUNTIME140.dll`, `api-ms-win-crt-*`). No WebView2 loader, no browser process, no Node/Electron runtime. |
| Runtime shape | Single self-contained exe (8,915,968 bytes); requires only the system OpenGL/Win32 DLLs + MSVC runtime already present on the machine; daemon/CLI are separate `nym-vpnd.exe`/`nym-vpnc.exe` in `C:\Program Files\NymLite` (not touched). |

### Performance sign-off vs Phase 0 baseline

Static measurements were taken in this worktree; live GUI runtime metrics were
deliberately **not** driven by the cutover automation (no new runtime flags were
added; only existing diagnostics `--bench`/`--idle` are available for the owner
to run). Legacy Tauri baseline recorded in this README's Phase 0 section:
release directory 6 files / 22.4 MB with a 17.6 MB `NymLite.exe`, 53.9 MB
working set plus ~770 MB across 12 `msedgewebview2.exe` processes; Tauri
installer size is not recorded in this repo.

| Metric | Baseline target | Measured / status |
| --- | --- | --- |
| Single exe size | Well below Tauri bundle size (recorded legacy release dir 22.4 MB / 17.6 MB exe; installer not recorded) | **PASS (static)**: `NymLite.exe` 8,915,968 bytes = 8.92 MB decimal (8.50 MiB) — 60.2% below the 22.4 MB release dir and 49.3% below the 17.6 MB legacy exe; one file. |
| Runtime dependency footprint | No Node/npm/Vite/Tauri/WebView2 | **PASS (static)**: `cargo tree` 0 matches; binary scan 0 matches for WebView2/wry/tauri; PE imports only system/Win32/OpenGL32 + MSVC CRT (table above). |
| Build determinism | Two consecutive release builds both green | **PASS**: both `cargo build --release` runs exited 0; identical 8,915,968 bytes and SHA-256 `968A57928DA3C923823530506485370638C98C02F75979BC12FFAE9BD67A39C2`. |
| Idle repaints | Only when visible Connect timer active (1 Hz while connected); otherwise none | **MANUAL** — see steps 1–2 below. |
| Map pan/zoom | ~60 fps (Phase 0 measured 164.8 fps at 165 Hz) | **MANUAL** — see step 3 below (`--bench 6` or manual pan/zoom). |
| Startup to usable UI | < 1 s | **MANUAL** — see step 4 below. |
| Idle CPU | ~0% | **MANUAL** — see steps 1–2 below with daemon attached/tunnel disconnected and tunnel connected. |
| Working set | Well below legacy Tauri 53.9 MB + ~770 MB WebView2 (Phase 0 native baseline 83–102 MB) | **MANUAL** — see step 5 below. |
| Unit / format / core gates | 162+ tests green; fmt clean; uniffi checks green | **PASS**: 169/169 tests (154 pre-polish baseline + 8 polish regression tests + 2 cutover regression tests + 5 cutover review-fix regression tests), `cargo fmt --check` clean, release build green, `cargo check -p nym-vpn-lib-types --features uniffi-bindings` and `cargo check -p nym-vpn-lib-uniffi` both exit 0 (one pre-existing unused-dependency manifest warning). |

The size and determinism rows above record the cutover commit `e94a656` build
(8,915,968 bytes = 8.92 MB decimal, 60.2% below 22.4 MB / 49.3% below 17.6 MB).
The current cutover review-fix build is 8,911,872 bytes = 8.91 MB decimal
(8.50 MiB) — 60.2% below 22.4 MB and 49.4% below 17.6 MB — with SHA-256
`CE312C358F48BA6619423F704A9BA957E3209046A08CFAABB33EFBC285ED5066`.

### Manual verification list (owner)

Runtime metrics (release exe at `C:\ta-nymlite-w5\release\NymLite.exe`):

1. **Idle CPU / repaints, daemon attached, tunnel disconnected** — Ensure
   `nym-vpnd` is running and the tunnel is Disconnected, launch
   `NymLite.exe`, leave the Connect screen visible and do not move the mouse.
   In PowerShell sample:
   `$p = Get-Process NymLite; $a = $p.TotalProcessorTime.TotalMilliseconds; Start-Sleep 5; $p.Refresh(); "delta ms: $($p.TotalProcessorTime.TotalMilliseconds - $a)"`.
   Expect ~0 ms over 5 s. Optional existing diagnostic:
   `& 'C:\ta-nymlite-w5\release\NymLite.exe' --idle 6` prints update count and
   self-closes; expect startup settle updates only, then none until close.
2. **Idle CPU / repaints, tunnel connected** — Connect the tunnel; the timer
   ticks 1 Hz only on the visible Connect screen. Sample CPU as above (expect
   ~0%), then switch to Settings/Locations (expect no steady repaints/0% CPU).
3. **Map pan/zoom fps** — Either run the existing diagnostic
   `& 'C:\ta-nymlite-w5\release\NymLite.exe' --bench 6` (expect sustained
   >=60 fps, Phase 0 measured 164.8 fps) or drag/wheel-zoom the Locations map
   and confirm smooth >=60 fps motion.
4. **Startup time** — From a cold launch, time from starting
   `NymLite.exe` until the Connect screen is visible/usable (stopwatch or
   process start vs window visible); repeat 3 times; target < 1 s.
5. **Memory working set** — After 5 s idle:
   `Get-Process NymLite | Select-Object WorkingSet64, PrivateMemorySize64`
   (divide by 1 MB); compare against the Phase 0 83–102 MB working set and the
   legacy Tauri 53.9 MB + ~770 MB WebView2 footprint. Record the number.

Rename-sensitive manual checks:

6. **Autostart upgrade** — With a legacy
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\NymLite` value pointing
   at `...\nymlite-desktop.exe` and `NymLite.exe` present in the same directory,
   launch `NymLite.exe` and confirm the log notes the startup upgrade and
   `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v NymLite`
   already holds the quoted `...\NymLite.exe` command (without toggling).
   Removing the sibling and relaunching leaves the legacy value intact and logs
   enabled-with-note; toggling `Launch with Windows` off then on still rewrites
   it. Toggling off removes only this value; any legacy
   `tauri_plugin_autostart` value stays untouched.
7. **Tray** — Launch `NymLite.exe`; confirm the tray icon, `NymLite` tooltip,
   state-aware menu (Show/Hide, Connect/Disconnect, Open Connect/Locations/
   Settings, Quit), close-to-tray hint, and Explorer-restart re-add still work;
   the hidden shell window class remains `NymLiteShellWindow`.
8. **Single-instance across old + new exe** — Put both `nymlite-desktop.exe`
   (pre-cutover build) and `NymLite.exe` in the same directory. Launch the old
   exe, then launch `NymLite.exe`: the second exits quickly and focuses the
   first (no second tray icon). Repeat in reverse order (new first, old second).
   Confirm a copy in a different directory can still run independently; note
   separate-directory old+new instances share `%APPDATA%\NymLite` shell
   state/logs and the `NymLite` Run value, and can produce two tray icons.
9. **Icon / data dir** — Explorer, taskbar and Alt-Tab show the embedded
   multi-size NymLite icon; state and logs still live under
   `%APPDATA%\NymLite\` (`shell-state.ini`, `logs\nymlite.log`).

## Wave 5: UI center-line fix, Settings centering, full settings surface

### 1a. Map center lines removed
- `map.rs` now exposes the shared pure graticule helpers `graticule_lats()`
  (`[-30, 30, 60]`) and `graticule_lons()` (`-150..=150` step 30, excluding 0);
  both map painters (`app.rs` `paint_grid`, `locations.rs`
  `paint_locations_world`) consume them, so no painter draws latitude 0 or the
  prime meridian any more. `lon_to_x(0) == MAP_WIDTH * 0.5`, so longitude 0 was
  the second exact-center-crossing line and is excluded too.
- `connect.rs` page glow was reworked from a hard-rimmed circle into a
  two-ring gradient triangle fan (`paint_page_glow`).

### 1b. Settings screen centering
- `settings.rs::show()` and `render_unavailable()` now center the 820px grid
  with the same math as the Connect card (`grid_offset_x(avail, width)`,
  allocated via `UiBuilder::max_rect`) instead of the left-hugging
  `allocate_ui_with_layout`; scrolling behaviour is unchanged.
- `onboarding.rs` already used `centered_card` — no change needed.

### 1c. Connect vs legacy parity
Reviewed connect.rs against legacy `Connect.tsx`/`styles.css` (route card,
route line, marker hit areas, error banner, mode segmented control, CTA,
page glow). Everything matches except the page glow noted above; no other
visual deltas were found.

### 2. Bridge (Wave 5 commands)
20 new commands via the existing `SessionClient`/`FakeClient`/`Command`/
`label()`/`execute_command` pattern, 10s timeout:
`SetEnableTwoHop`, `SetNetstack`, `SetEnableCustomDns`, `SetCustomDns`,
`SetMixnetTraffic`, `SetFrontingMode`, `SetTransportPreference`,
`SetEnableGeoLocation`, `SetGatewayIndependence`,
`SetGatewayIndependenceNotifications`, `NetworkStatsSetEnabled`,
`NetworkStatsAllowDisconnected`, `SplitTunnelSetEnabled`,
`SplitTunnelAddApp`, `SplitTunnelRemoveApp`, `SplitTunnelClear`,
`SplitTunnelSupported`, `GeoExclusionSetEnabled`,
`GeoExclusionSetListenPort`, `GeoExclusionSetCountries`.
- Wave 5 settings errors are sanitized in the bridge to fixed friendly codes
  (`settings-rpc-failed`, `bridge-transport-disabled`, `dns-too-many-servers`,
  `dns-empty-server-name`); raw daemon/transport text never crosses to traces,
  events or notices. `friendly_error` maps the codes to fixed text.
- Config events remain authoritative: `apply_config` bumps the config revision
  and Settings drafts only auto-refresh while not dirty.

### 3. Settings surface additions
- Connection card: **Two-hop routing** toggle (WireGuard mode only; the toggle
  is disabled with a note in Mixnet mode since the mixnet is always two-hop).
- **Custom DNS** card: enable toggle, editable server rows (Plain / TLS /
  HTTPS / QUIC, max 5, IP + optional port validation, server name required for
  TLS/HTTPS/QUIC, HTTPS query path), applied as the ordered chain
  `SetEnableCustomDns` → `SetCustomDns` (client-side mirror of the daemon's
  `DnsServer::normalize`: port 0 → default, leading `/` on the query path).
- **Privacy** card: network statistics, statistics-when-disconnected and
  gateway geo-location filtering.
- **Split tunneling** card: `is_split_tunnel_supported` is queried once per
  session and the card is hidden unless supported; enabled toggle (direct) and
  an app list applied as the ordered chain `SplitTunnelClear` +
  `SplitTunnelAddApp` per path — the clear-then-re-add strategy is always
  correct for arbitrary add/remove mixes without diffing against a stale
  snapshot.
- **Advanced** card (collapsed by default; collapsed = header only): netstack,
  gateway independence (+ notifications), domain fronting segmented, bridge
  transport segmented (`None` = automatic QUIC-first fallback), mixnet tuning
  block (Mixnet mode only; poisson 0–200, average packet delay 0–200, message
  sending delay 5–50 mirrored from the daemon validator, plus disable flags
  and performance floors), and geo exclusion (enabled, service port, excluded
  two-letter country codes) applied as the ordered chain
  `GeoExclusionSetEnabled` → `GeoExclusionSetListenPort` →
  `GeoExclusionSetCountries`.
- `min_gateway_vpn_performance` is not exposed: there is no proto RPC for it.
- All editor fields are optimistic with per-step rollback; failures keep the
  screen draft for retry, and a successful chain lets the next authoritative
  config event refresh the draft.

### Wave 5 gate results
| Check | Result |
| --- | --- |
| `cargo test` | 187 passed (up from 169; bridge Wave 5 RPC/sanitization, settings DNS/mixnet/geo/split helpers, graticule, centering, chain/rollback tests) |
| `cargo fmt --check` | clean |
| `cargo build --release` | `NymLite.exe` produced |

### Wave 5 manual verification list
1. Connect and Locations maps: no horizontal line at the equator or through
   the map's exact centre; page glow looks soft-edged.
2. Settings screen at narrow and wide window widths: the card column is
   horizontally centered (previously left-hugging), and scrolling still works.
3. Two-hop toggle off/on in WireGuard mode; disabled with note in Mixnet mode.
4. Custom DNS: add up to 5 servers, invalid IP/port/SNI shows a friendly
   validation error; Apply commits and the daemon config event refreshes the
   rows; Revert discards edits; failure keeps the draft.
5. Split tunneling card hidden when unsupported; when supported, add/remove
   paths, Apply commits clear+re-add, enable toggle round-trips.
6. Advanced card collapsed by default, opens on click; mixnet tuning only in
   Mixnet mode; out-of-range tuning values rejected with friendly text; geo
   exclusion port/countries validation.
7. Toggle every Privacy row and confirm rollback text on failure (e.g. stop
   the service before toggling) — notices show fixed friendly text only.

## Connect parity, polish and daemon auto-start gate (main checkout)

Implemented in the main checkout against the legacy build
(`C:\ta\release\NymLite.exe` reference only; `nym-vpn-app/` untouched):

- **Connect parity**: synchronous view (no Connect pan/zoom/animation path or
  country hover/selection), legacy map frame `min(100% - 32px, 1060px)`
  (900px cap at ≤720px height), transparent ocean with the graticule painted
  above country fills, legacy SVG route arc (dashed flow gradient), legacy
  marker pins, border-box card heights and page glow. Scripted drag+wheel on
  the Connect map gave 0 differing pixels vs legacy in the map region.
- **Locations**: wheel zoom matches legacy (`exp(delta * 0.0018)`, clamp
  [0.5, 2], per-event unit conversion; identical scripted input = 400% on
  both), zoom HUD paint order (background before buttons), legend/Fit-label
  ≤720px breakpoints. Drag pan, wheel-at-cursor, double-click zoom (180%),
  keyboard shortcuts and Fit verified by scripted input + screenshots.
- **Polish**: system Segoe UI Regular/Semibold/Bold registered at runtime
  (`theme::install`; graceful fallback in headless tests) and applied at the
  legacy-weighted sites; icon glyphs corrected to the legacy paths (Refresh,
  Gear, Globe meridian, Power, Clock, Plus/Minus stroke); new Bolt/Layers
  entry pills and Home/Server count-chip icons. Screenshot-verified.
- **Country names**: legacy ISO-3166 long forms via `rust_iso3166`
  (e.g. "United States of America", "Russian Federation"; XK/KS → Kosovo).
- **Daemon auto-start on launch** (`bridge.rs`): if the named pipe is
  unreachable *before this process ever connected* (service inactive at
  launch), the bridge makes one elevated attempt — non-elevated PowerShell
  `Start-Process sc.exe -ArgumentList 'start','nym-vpnd' -Verb RunAs -Wait`
  (UAC) on a blocking thread — then reconnects. It never fires on
  `AuthDenied` (service up), never re-fires after a mid-session drop, and
  never stops/restarts the service (`sc start` only). Opt out with
  `NYMLITE_NO_DAEMON_AUTOSTART=1`. The running-service path was verified live
  (no prompt, "Service connected"); the down path is unit-tested (decision
  matrix + command shape). The down path was subsequently live-tested with
  owner permission (service stopped while disconnected): one UAC prompt,
  `sc start nym-vpnd` succeeded, app flipped to "Service connected".
- **Settings/Locations declutter + connect progress**: redundant "Settings"
  and "Locations" page titles/subtitles removed (top bar already labels the
  tab); Locations toolbar merged into one row (search + gateway-class
  segmented + help tip left, chips + Map/List + Entry/Exit right; responsive
  hiding below 950pt available width); Locations map stage filled with
  `SURFACE` and stronger rail/stage borders. Split tunneling's Revert/Apply
  staging removed — Add/Remove now apply immediately via single
  `SplitTunnelAddApp`/`SplitTunnelRemoveApp` RPCs (optimistic + rollback,
  never clear+re-add); listed apps show real Win32 thumbnails
  (`widgets/app_icon.rs`, `SHGetFileInfoW`, quoted daemon paths normalized).
  Advanced-card rows right-aligned to match split-tunnel toggle/Add-app
  column. Connect now surfaces daemon progress: stage name, retry try #,
  selector-fallback flag, and a "Still working…" hint after a stage exceeds
  30s (`nodes::connecting_sub`, 100ms repaint while Connecting; no elapsed
  timer while connecting — the session timer starts at full connection from
  the daemon's `connected_at`), plus a 7-segment bar under the sub-line
  shown only while Connecting (small segments, no labels; completed/
  current/upcoming in three tones, current pulsing). Both the bar and the
  sub-line text show the same paced stage
  (`nodes::paced_progress_stage_index`, ~0.8s per stage, capped at the
  daemon's actual stage via `nodes::progress_state_for_index`), so all
  seven stage texts actually appear in order (the daemon itself races
  through stages 1–5 in ~0.1s); the bar reaches the final segment at
  ~4.8s, shortly before a typical connect completes — and a faster
  connect simply leaves the schedule behind. A
  client-side watchdog (`nodes::connect_watchdog_should_fire`, 20s in the
  final stage on try #1) disconnects and reconnects once per manual connect
  with a fresh gateway selection instead of waiting out the daemon's ~30s
  retry timeout; a manual disconnect cancels the cycle. Stage transitions
  (with per-stage duration and try #) are logged at INFO
  (`connecting stage: …` in `app::track_connecting`); live timing shows
  stages 1–5 take ~0.1s, Registering ~1.1s, and the final tunnel-establish
  handshake the rest of a typical ~7s connect (daemon-side; a ~30s final
  stage ends in the daemon's own retry on a different gateway).
  Locations map round: graticule evenly spaced in screen space including
  equator/prime meridian (`map::graticule_lats`/`graticule_lons`); world
  regenerated to 72°S incl. Antarctica (`tools/gen-world-ne.mjs`, legacy
  untouched); panning wraps around the dateline (`MapView::wrap_offsets`,
  painters draw offset copies, hit-tests normalize x); collapsed regions
  are per-hop and no longer cleared on hop/country changes, persisted to
  `%APPDATA%/NymLite/locations-prefs.ini` together with pinned favorite
  gateways (pin toggle on gateway rows, Favorites section in the rail);
  Automatic/Random pills toggle off when clicked again while staged; the
  redundant drag/scroll hint text removed from legend and empty rail.
  Locations follow-ups: stage glow circle removed, country borders
  brightened (`theme::COUNTRY_STROKE`), dateline seam stroke segments
  skipped, rail country-header accent bar replaced by border + tint,
  Favorites rows unpin via the left pin with load bars on the right and a
  centered header. Refresh/apply round: Refresh and Locations
  "Apply & reconnect" now send a daemon `reconnect_tunnel`
  (`Command::ReconnectTunnel`) when the tunnel is active so the new exit
  takes effect immediately; all notice toasts auto-dismiss after 5s
  (`NOTICE_TTL_MS`, `notice_expired`); the 24h exit-rotation history is
  persisted as `exit_history=CODE:MS` lines in `locations-prefs.ini`
  (pruned at 24h); the Connect map fills the full stage width (legacy
  1060px cap dropped) and shares the Locations outline painter (0.9px
  stroke, `map::ring_visible_segments` seam skipping); rail/Favorites
  scroll content uses the scroll-viewport width so gateway rows no longer
  paint past the panel's right border, with trailing bottom padding.

### Gate results
| Check | Result |
| --- | --- |
| `cargo test -p nymlite-app` | 203 passed |
| `cargo fmt --check` | clean |
| `cargo build --release` | `C:\ta-nymlite\release\NymLite.exe` produced and launched screenshot-verified |

## Legacy retirement plan

**Deletion is deferred until the owner's manual sign-off.** This cutover commit
does **not** modify or delete anything under `nym-vpn-app/`; the legacy Tauri
app stays runnable as the fallback client.

When the owner signs off on the native shell:

1. **Delete `nym-vpn-app/`** entirely (Tauri backend, React frontend, Vite
   config, `package.json`/lockfile, `e2e/`, `public/`, `.pkg/`, docs and
   `CHANGELOG.md`). The shared Rust core stays in `nym-vpn-core/`.
2. **Remove its build/package entries**: `.github/workflows/build-nym-vpn-app-windows.yml`,
   `build-nym-vpn-app-linux.yml`, `build-nym-vpn-app-macos.yml`, the
   `nym-vpn-app` update steps in `.github/workflows/bump-all-platforms.yml`,
   the `nym-vpn-app` entries in `crowdin-configs/linux-windows.yml`,
   `fastlane/Fastfile`, and `scripts/release-changelog/` references. Add a
   native-shell build/release workflow (or documented local release step) for
   `nymlite-desktop/` if CI packaging is still wanted.
3. **Update docs**:
   - `NYMLITE.md` — replace the "Desktop app (`nym-vpn-app`)" Tauri/React
     section with the native `nymlite-desktop/` shell description; drop the
     Node.js/Tauri desktop prerequisites and `npm run build` / `npm run build:app`
     build steps; point the desktop build section at
     `nymlite-desktop/README.md`; remove the "Tauri app remains runnable" note.
   - Root `README.md` — change the desktop platform row from `nym-vpn-app`
     (Tauri + TypeScript) to `nymlite-desktop` (native Rust + egui,
     `NymLite.exe`) and adjust stack/contributing wording.
   - `nymlite-desktop/README.md` — drop links to `../nym-vpn-app` as a live
     reference, turn legacy parity notes into historical notes, and remove
     this retirement plan once executed.
   - `nymlite-desktop/HANDOFF.md` — mark legacy retirement complete and point
     to the native shell docs only.
   - `nym-vpn-app/CLAUDE.md` and `nym-vpn-app/README.md` disappear with the
     directory; audit remaining `nym-vpn-app` references with
     `rg nym-vpn-app` (e.g. `scripts/release-changelog/README.md`,
     `crowdin-configs/`, `fastlane/`, `.github/workflows/`).
   - Legacy `tauri_plugin_autostart` Run values are not deleted by NymLite;
     note in the retirement runbook to remove them via the legacy uninstaller
     or manual registry cleanup if still present. Also audit the `NymLite` Run
     value: NymLite startup auto-upgrades a same-directory legacy
     `nymlite-desktop.exe` entry when `NymLite.exe` is present, but the
     retirement runbook should remove any leftover legacy-named path/duplicate
     startup entry explicitly rather than relying on the running app.
4. **Do not touch** `C:\Program Files\NymLite` daemon/CLI or the installed
   service as part of the file retirement; those stay the system backend.

## Next phase

Phases 0–5 and the pre-cutover polish round are complete; the native shell is
cutover-ready as `NymLite.exe` and the performance sign-off static checks pass.
Remaining: the owner's manual runtime/rename checks above and sign-off before
executing the legacy retirement plan. Locations persistence now covers
collapsed regions, favorite gateways and the 24h exit-rotation history in
`%APPDATA%/NymLite/locations-prefs.ini` (see the Locations rounds above);
view mode / client region marks remain session-only.
