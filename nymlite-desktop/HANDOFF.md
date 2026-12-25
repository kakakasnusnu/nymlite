# NymLite native desktop — handoff for Hermes orchestration

Updated: 2026-12-25 (hardening pass; earlier entries below are historical)
Repo: `https://github.com/kakakasnusnu/nymlite` (local canonical checkout: `C:\ta\NymLite-source`)
Branch / HEAD: `main` (the `nymlite/native-shell` branch and pre-Wave-5 history referenced below are historical)
Worker model: `opencode-go/deepseek-v4.1-flash#high` for ALL OpenCode build and
reviewer runs (owner directive). The orchestrator (Hermes) never edits project
code; it plans, launches OpenCode runs in worktrees, verifies gates, merges, and
reports.

## What this project is

NymLite is a Windows-only fork of `nym-vpn-client` (`nym-vpn-v2026.18.1`) with:

- a patched Rust daemon/core (`nym-vpnd` / `nym-vpn-core`), and
- a new lightweight native Rust + egui desktop shell under `nymlite-desktop/`.

The legacy Tauri app was RETIRED after owner sign-off: `nym-vpn-app/`
sources and its CI/build entries are deleted (see Legacy retirement in
`nymlite-desktop/README.md`). `nym-vpn-core/` and the installed daemon
remain the system backend.

## Ground truth files

- `nymlite-desktop/README.md` — status, architecture, per-wave gate history,
  manual verification checklists, retirement plan.
- `nymlite-desktop/crates/nymlite-app/src/` — the native shell.
- `NYMLITE.md` — feature/project notes.
- Historical parity notes against the retired legacy app are recorded in
  the `nymlite-desktop/README.md` gate history.

## Status: ALL WAVES COMPLETE AND REVIEWER-SHIPped

Owner has been verifying UI fixes manually by eye; ask the owner to CONFIRM a
specific fix before treating it as done. No screenshots — the owner verifies.

### Current gate (post-Wave-5 rounds)

- all tests green at time of writing (215 then; 258 after the round-2 fixes — CI is the source of truth), `cargo fmt --check` clean, release build produces
  `%CARGO_TARGET_DIR%\release\NymLite.exe`.
- Core uniffi checks green (run from `nym-vpn-core/`:
  `cargo check -p nym-vpn-lib-types --features uniffi-bindings`,
  `cargo check -p nym-vpn-lib-uniffi`).
- Core changes since the Phase 4 zeroization work: leak/panic fixes and IPC
  tests (`db9d04137`), IPC path normalization + exit-class push-without-reconnect
  (`1cc0cdf91`), sibling `nym-vpnc.exe` IPC acceptance (`cd401b6f1`). See
  `docs/patch-queue.md`.

### Commit chain (oldest → newest; historical — landed on `main` via the retired `nymlite/native-shell` branch)

| Commit | Wave | Content |
|---|---|---|
| `07e9464` | 0–1b | Map spike, daemon bridge, live status, lockdown core patch |
| `aba1e09` → `1ab48d0` | 1 | Phase 2: module split, command bridge, widget kit, Connect screen + review fixes (refresh wedge, snapshot failure, bridge death, command concurrency, mode rollback) |
| `ac90816` → `5faa59f` | 2A | Phase 4: Settings + Onboarding, account RPCs, lockdown, auto-connect + 2 fix rounds (phrase zeroization via `ZeroizingStoreAccountRequest`, closed-set account error codes) |
| `b1fc7ea` → `1fc5948` | 2B | Phase 3: Locations (map/list, staged draft apply, regions) + 2 fix rounds (config_revision rollback guard, apply invariants) |
| `42a9888` + `cb179db` | 2-int | Integration merge + follow-up (exit-class pref rollback, cross-phase class guard, exit-class logic unified) |
| `6d27abc` → `586046d` | 3 | Phase 5: Windows shell (tray, autostart, toasts, single instance, https-only links, startup error screen, logger) + review fixes (window show lifecycle, tray gating, quit semantics, physical-px DPI geometry) |
| `81287b8` | 4-pre | Pre-cutover polish (DPI rescale settle, bounded quit deadline, logger try_lock, hex/octal IPv4 rejection, autostart dual-name compare) |
| `e94a656` | 4-cut | Cutover: `NymLite.exe` rename (mutex alias covers old+new), autostart writes new name, no-WebView2 confirmation, perf sign-off table, retirement plan |
| `99083cf` | 4-fix | Cutover review fixes (maximized DPI settle, autostart auto-upgrade of legacy Run values, best-effort quit Disconnect, docs) |
| `8fae809` | 5 | Wave 5: center-line fix (shared `graticule_lats/lons` helpers, equator + prime meridian removed from both painters), Settings + banner horizontal centering, connect glow gradient, 20 new daemon bridge commands, full settings surface (Two-hop, Custom DNS card w/ 5-server editor, Privacy, Split tunneling w/ clear+re-add chain, collapsed Advanced: netstack/gateway-independence/fronting/transport/mixnet-tuning/geo-exclusion). `min_gateway_vpn_performance` NOT exposed — no proto RPC exists. Friendly error codes: `settings-rpc-failed`, `bridge-transport-disabled`, `dns-too-many-servers`, `dns-empty-server-name` |
| `29ae5e0` | 5-polish | Stray marker line fix (route dashes cleared marker halos), Connect map made fully STATIC (pan/zoom/double-click/keys removed; Locations keeps pan/zoom), polish pass (buttons/segmented inset highlights, input focus borders, legacy pop shadows, settings margins, top-bar spacing) |

### Worktrees under `<opencode-worktree-dir>\`

`brave-wolf` (P2), `misty-river` (P3), `neon-otter` (P4), `lucky-nebula`
(integration), `proud-moon` (P5), `cosmic-tiger` (pre-cutover polish),
`neon-engine` (cutover), `tidy-cabin` (wave 5), `neon-cactus` (wave 5 polish).
Each has its own `CARGO_TARGET_DIR` (`%CARGO_TARGET_DIR%` (per-worktree));
`CARGO_HOME=%CARGO_HOME%` shared. Long runs: `terminal(background=true, notify=true)`;
if a foreground run dies at 600 s, resume the surviving session with
`opencode run --auto -s <ses_id>` in the SAME worktree. Briefs longer than a few
KB must be passed via a file (`$(cat brief.txt)`) — inline heredocs get
truncated by the shell wrapper (this bit once).

## Architecture (current)

- `crates/nymlite-app/src/main.rs` — thin entry + shell wiring.
- `src/app.rs` — app state, router, top bar, map painting (`paint_grid` uses
  shared `map::graticule_lats/lons`), settings actions (`send_setting`,
  `bool_setting`, `PendingChain` ordered apply chains with per-step rollback,
  config-revision guard).
- `src/bridge.rs` — background thread + current-thread Tokio; UI→daemon command
  channel: ordered execution (pinned future), 10 s per-RPC timeout, reconnect,
  `BridgeExitGuard`, error sanitization (closed-set friendly codes, raw daemon/
  transport text never reaches traces/events/notices), `SessionClient` trait +
  `FakeClient` test double. Commands: Connect/Disconnect, SetMode, Set entry/exit
  point/class, 13 config setters, account ops (AddAccount via
  `ZeroizingStoreAccountRequest` — recovery phrase zeroize-on-drop end-to-end,
  never logged/displayed), gateway lists, split-tunnel/geo-exclusion/stats.
- `src/screens/{connect,locations,settings,onboarding}.rs` — full screens.
  Connect: static map (auto-frame only), route card, markers, CTA. Locations:
  pan/zoom map + list views, staged draft + Apply bar, regions. Settings: all
  daemon-backed rows + DNS/Privacy/Split-tunnel/Advanced cards. Onboarding:
  24-word phrase input with friendly errors.
- `src/shell/` — Windows integration: tray (change-gated menu, state-aware),
  window state persistence (physical px, DPI settle), autostart (HKCU Run,
  legacy-value auto-upgrade), single instance (mutex alias old+new exe name),
  toasts, external links (strict https-only validation), rotating logger
  (panic-hook safe), startup error screen (`NYMLITE_SIMULATE_STARTUP_FAILURE=1`).
- `src/widgets/` — buttons, toggles, segmented, inputs, badges, popovers
  (HelpTip), legacy-styled shadows/inset highlights.
- `src/nodes.rs` `exit_class_from_flags/config` — single unified exit-class
  implementation (Settings delegates to locations' revision-guarded path).

## Invariants that must never regress

1. RPC stays off the UI thread; daemon config events are authoritative over
   optimistic UI state; ordered command chains abort on first failure and keep
   the screen draft; rollback skipped when a newer config event arrived
   (`config_revision` guard).
2. Recovery phrase: zeroize-on-drop through the whole RPC path
   (`ZeroizingStoreAccountRequest`), redacted Debug, never logged/persisted/
   echoed; account errors remap to fixed codes before any trace/event/notice.
3. Idle CPU ~0, repaints only event-driven or bounded while busy/connected-
   visible; no polling threads; tray menu rebuilt only on state change.
4. External links: https-only, no shell interpolation, hex/octal host labels
   rejected. Registry: HKCU only. No secrets in logs.
5. Renderer stays eframe/egui glow — do NOT switch to wgpu.
6. Agent-operator rule: never stop/restart the nym-vpnd service by hand and
   never modify files under `%ProgramFiles%\NymLite` outside the app's own
   installer flows (this constrains verification agents, not end users).
   Exception (owner-authorized): the bridge may *start*
   `nym-vpnd` once at launch when the pipe is unreachable before ever
   connecting (elevated `sc start` via UAC; never on AuthDenied/mid-session
   drops; `NYMLITE_NO_DAEMON_AUTOSTART=1` opts out). Screenshots are
   authorized for verification when the owner asks.

## Open follow-ups (from reviews, non-blocking)

- Done: README status/counts updated (215) and the Connect parity/polish/
  daemon-auto-start/declutter/connect-progress/Locations/refresh-reconnect
  gates recorded in README. Refresh + Locations Apply now auto-reconnect an
  active tunnel (`Command::ReconnectTunnel`, live-verified: exit changed to
  Spain and reconnected without manual action); notices auto-dismiss after
  5s; 24h exit history persists in `locations-prefs.ini` (`exit_history=`);
  Connect map fills the stage width with the shared outline painter; rail
  scroll rows no longer overflow the panel's right border.
- Split-tunnel support query retries after a transient failure (5s backoff
  gate, `split_tunnel_query_retry_after`).
- `sanitize_setting_error` uses keyword-group matching (closed code set, no
  raw-text leaks) so daemon rewordings keep their specific friendly message.
- Commit identity scrubbed to `kakakasnusnu
  <kakakasnusnu@users.noreply.github.com>` across all history (tree unchanged);
  stale Dependabot branches and wave worktrees removed locally. (Historical
  note: the repo is now public as a fork; inherited upstream branches/tags
  on the remote are tracked in the hardening plan, Phase 5.)
- Locations view mode, exit-class pref, and client region marks persist in
  `locations-prefs.ini` (`view_mode=`/`exit_class=`/`region_mark=` lines;
  each writer preserves the others' lines).
- Post-ship backlog: WM_DPICHANGED window-proc subclass (mixed-DPI late
  rescale), disk persistence for shell-state beyond geometry,
  uniffi pre-first-poll zeroization window,
  refresh watchdog margin, keyboard/AccessKit.
  (`connect_client` RPC timeout: done in the hardening pass.)

## Owner verification model

The owner granted full self-verification (scripted input + screenshots) for
the Connect parity / Locations / polish rounds; all were verified against the
legacy build at 1600×1000 (Connect drag+wheel: 0 differing map pixels;
Locations wheel: identical 400%, double-click 180%). Current build: `%CARGO_TARGET_DIR%\release\NymLite.exe`
(main checkout `CARGO_TARGET_DIR`); release asset is the NSIS installer
`NymLite_<version>_x64-setup.exe` (see `installer/NymLite.nsi`), which
installs the app plus the bundled `nym-vpnd` daemon service only — the
official Nym GUI app is never installed.
Launch with `nym-vpnd` Running verified live ("Service connected", no UAC).
Daemon-down auto-start also live-tested with owner permission (service
stopped while disconnected → one UAC → Running → "Service connected");
split-tunnel immediate Add/Remove (notepad.exe) and live Connect/Disconnect
with stage+elapsed progress likewise verified live, agent unaffected.

## If resuming from scratch

1. Read this file + `nymlite-desktop/README.md`; verify you are on
   `main` at the latest commit (`git status --short` clean). (The
   `nymlite/native-shell` branch was merged and retired; references to
   it below are historical.)
2. Ask the owner which pending verification items passed/failed.
3. Failed items → one OpenCode fix run (brief via file, new worktree,
   `%CARGO_TARGET_DIR%`), gate, hard-reviewer, ff-merge, ask owner again.
4. Legacy retirement is complete (owner sign-off + mechanical pass); the
   one-time operator runbook (legacy Run-value cleanup) is in the README.
5. Backlog items are optional; run them only on owner request.
