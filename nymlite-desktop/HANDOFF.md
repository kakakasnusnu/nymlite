# NymLite native desktop — handoff for Hermes orchestration

Updated: 2026-12-21
Repo: `C:\Users\kiwi\Documents\Default Project`
Current branch / base commit at handoff: `main` at `7f2a5c1`
Old OpenCode plan session: `ses_d68f7a27fffd84D3opdNkGZgMd` (do not resume it; it is 1,262 messages and ended in Plan mode with no handoff written)

## What this project is

NymLite is a Windows-only fork of `nym-vpn-client` (`nym-vpn-v2026.18.1`) with:

- a patched Rust daemon/core (`nym-vpnd` / `nym-vpn-core`), and
- a new lightweight native Rust + egui desktop shell under `nymlite-desktop/`.

The legacy Tauri app in `nym-vpn-app/` stays untouched as the fallback and
visual/behavioural reference until the owner's manual sign-off. The native
shell cutover to `NymLite.exe` (Wave 4 step 2) is complete; legacy retirement
is deferred until sign-off — see the Legacy retirement plan in
`nymlite-desktop/README.md`. Do not remove `nym-vpn-app/` before sign-off.

## Ground truth files

Read these before changing anything:

- `nymlite-desktop/README.md` — status, architecture, gate results, build commands.
- `nymlite-desktop/crates/nymlite-app/src/` — current native shell.
- `NYMLITE.md` — feature and project notes.
- Legacy UI reference: `nym-vpn-app/src/screens/Connect.tsx`, `Locations.tsx`,
  `Settings.tsx`, `Onboarding.tsx`, `nym-vpn-app/src/store/app.ts`,
  `nym-vpn-app/src/lib/` (`nodes.ts`, `exit-rotation.ts`, `errors.ts`, `map.ts`),
  `nym-vpn-app/src/styles.css`, and `nym-vpn-app/src-tauri/` for RPC usage.

## Completed and verified

### Phase 0 — map spike: complete

- Workspace `nymlite-desktop/` scaffolded; generated `world_countries.rs`
  (174 countries, 9,897 vertices, 9,062 triangles).
- Renderer decided: **eframe 0.32.3 + egui 0.32 with the glow OpenGL backend**.
  Do not switch to wgpu: it kept a DX12 worker thread at 100% CPU while idle.
- Gate passed: 164.8 fps sustained pan, zero idle repaints/CPU, 83–102 MB working set,
  4/4 tests.

### Phase 1 — daemon bridge + live status: complete

- `src/bridge.rs`: background thread + current-thread Tokio runtime;
  `RpcClient` snapshot (`get_info`, `get_config`, `get_tunnel_state`,
  `get_account_state`) then `listen_to_events`; reconnect after 2 s or on Retry.
- `src/status.rs`: legacy status semantics and error text; 8 tests.
- Top bar live status pill, tooltip, Retry; `build.rs` checks daemon semver against
  `vpnd_compat.toml` (`>=2026.18.1`).
- Gate passed: 12/12 tests, live service connected, idle CPU 0 ms, release exe ~6.33 MB.

Current shell is still mostly the Phase 0 spike surface:
- `src/main.rs` is ~32 KB and contains the app, top bar, spike map stage and list.
- `src/bridge.rs` is currently one-way (daemon → UI). Phase 2 must add a UI → daemon
  command channel for connect/disconnect/config/node/mode/settings operations.
- Map and list are spike surfaces, not the product Connect/Locations screens.
- Top bar status is already built; theme/status helpers exist in `src/theme.rs` and
  `src/status.rs`.

### Phase 1b / Track B — lockdown core patch: complete and verified live

- Core (uncommitted, in working tree):
  - `lockdown_mode` persisted in config v17 with serde default; migrated as false
    from v13–v16; exposed in `VpnServiceConfig` and proto field 39.
  - `SetLockdownMode` RPC in proto, RPC client, `nym-vpnd` command interface, service
    command; `TunnelSettings.lockdown_mode` + diff field.
  - State-machine checks: Disconnected / Offline(reconnect=false) / explicit offline
    disconnect apply blocked firewall policy when lockdown is on; toggling off resets
    firewall; cold start with persisted lockdown initializes `Blocked(vec![])`;
    graceful shutdown resets firewall in all desktop states so a service stop does
    not leave persistent WFP boot-time blocks; ErrorState remains blocked.
  - CLI escape hatch: `nym-vpnc lockdown get`, `nym-vpnc lockdown set on|off`.
- Built daemon/CLI and installed in `C:\Program Files\NymLite` (elevated step was
  done); daemon unit tests 150 passed; live gate 73/73 checks passed.
- **Native UI does not expose lockdown yet.** That belongs in Phase 4 Settings plus
  bridge extension.

### Current uncommitted state (important)

As of this handoff, `git status` shows the completed work is **not committed**:

- Modified: `.gitignore`, `NYMLITE.md`, and 22 core files under `nym-vpn-core/`
  (config, proto, service, state machine, `nym-vpnd`, `nym-vpnc`).
- Untracked: `nymlite-desktop/` and
  `nym-vpn-core/crates/nym-vpnc/src/commands/lockdown.rs`.
- `.worktrees/` is empty and ignored (added for Hermes worktree isolation).

**Worktree warning:** `opencode run --worktree` and Hermes worktree-isolated
subagents start from `HEAD`. Until the completed work is committed, they will not
see `nymlite-desktop/` or the lockdown proto/RPC changes, and compilation will fail.
Checkpoint/commit before any orchestrated phase run.

Suggested checkpoint (user should inspect first; do not include unrelated files):

```powershell
$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')
cd 'C:\Users\kiwi\Documents\Default Project'
git switch -c nymlite/native-shell
git status --short
git add .gitignore NYMLITE.md nym-vpn-core nymlite-desktop
git commit -m "nymlite: native egui phases 0-1b and lockdown mode"
```

Keep `C:\Program Files\NymLite` and the runnable legacy app untouched unless a phase
explicitly says otherwise.

## Remaining phases (in order)

### Phase 2 — Theme/widget kit, command bridge, Connect screen

Build on the Phase 1 bridge and top bar. This is also the **parallelization
foundation**:

- Split `src/main.rs` into clear modules before screens grow, e.g.:
  - app state/actions and screen router,
  - docs/reference parity for Connect/Locations/Settings/Onboarding,
  - `screens/connect.rs`, `screens/locations.rs`, `screens/settings.rs`,
    `screens/onboarding.rs` placeholders,
  - `widgets/` reusable kit (buttons, toggles, segmented controls, badges,
    inputs, popovers, scrollable lists, tooltips).
- Extend `Bridge` with a command channel (UI → daemon thread → `RpcClient` calls)
  and response/error events or an action-result channel. Keep daemon events
  authoritative; do not move RPC into the UI thread.
- Port the theme/spacing/typography/icons/flags needed by Connect; build the Connect
  screen: route map, entry/exit summary, connection timer, Connect/Disconnect, mode
  toggle, live status/keepalive behavior.
- Gate: full Connect parity with legacy `Connect.tsx`; tests pass; `cargo fmt --check`;
  idle CPU near zero; timer repaints only while connected and visible; release build
  starts and runs; report manual checks (no screenshots).
- Commit the Phase 2 result in its worktree and report commit SHA + worktree path.
  This commit is the base for parallel Phase 3/4/5 work.

### Phase 3 — Locations (largest phase)

Port legacy `Locations.tsx` on top of the Phase 2 module/command contract:

- Map + List views, search, filters and counts, Entry/Exit selector,
  Automatic/Random, class badges, help tooltip.
- Map pan/zoom/hover/click, country dots, right-hand country panel, staged
  highlight, map rail.
- Draft state and Apply bar semantics: Cancel / Apply / Apply & reconnect; only
  while a draft exists; daemon state is authoritative and failures preserve draft.
- Regions exactly as legacy:
  - region header click only collapses/expands;
  - separate selector stages the region;
  - native US state / client-side random gateway on Apply;
  - `Other` selectable client-side;
  - remember active-region origin so header and gateway row both show Active;
  - exit class filter rules and client-side region marks persisted as in legacy.
- Gate: wire-by-wire parity with the Locations checklist/legacy behavior; unit tests
  for selection keys, region grouping/native detection, class flag rules; `cargo test`,
  `cargo fmt --check`; report manual verification items.

### Phase 4 — Settings and Onboarding

- Extend `Bridge` with settings/account RPC commands needed by legacy
  `Settings.tsx` / `Onboarding.tsx`: mode, exit class, LAN, IPv6, ad-block, conflict
  detection, bridge, account state/ID/traffic, forget device; include the new
  **lockdown mode** RPC (`set_lockdown_mode`) and **auto-connect** settings so the
  native UI can drive them.
- Add Settings screen and Onboarding (recovery phrase entry, create/sign-in links).
  Recovery phrase handling: send only to daemon, zeroize after use, never log or
  persist in UI state.
- Do not change core RPC/config semantics unless a verified bug requires it; if a
  core change is needed, keep it isolated and flag it for review.
- Gate: every current setting works through the daemon; lockdown and auto-connect
  toggles work live; secret handling verified; tests/fmt; manual checks.

### Phase 5 — Windows integration and polish

- Tray icon/state-aware menu, single-instance mutex, autostart (`HKCU\...\Run`),
  toast notifications for tunnel state changes/failures, window position/size
  restore, dark title bar/no startup flash, external links via default browser,
  startup error screen, logging.
- Startup settings surface: launch with Windows (UI registry), Connect on startup
  (daemon `auto_connect`), lockdown (daemon-enforced) — wire labels/behavior to match
  Mullvad-style semantics and existing config.
- Trim expensive animations/blur effects where they cost GPU time.
- Gate: shell behaves like legacy app; manual verification of tray/close-to-tray/
  reopen/second launch/sleep-resume/autostart; tests/fmt.

### Cutover and performance sign-off (after Phases 2–5)

- **Done in Wave 4 step 2**: release binary renamed/built as `NymLite.exe`
  (Cargo package/lib remains `nymlite-app`; single-instance mutex, autostart
  write path, icon embedding, docs updated). Confirmed no Node/npm/Vite/Tauri/
  WebView2 in runtime or build (`cargo tree` + binary scan + PE imports), and
  filled the performance sign-off table in `nymlite-desktop/README.md`
  (static measurements recorded; live runtime metrics remain manual checks for
  the owner).
- Legacy `nym-vpn-app` stays runnable and untouched until the owner's manual
  sign-off; retirement is prepared as a plan only in
  `nymlite-desktop/README.md` (delete `nym-vpn-app/` and its build entries,
  then update `NYMLITE.md`, `CLAUDE.md`/READMEs).
- Compare against Phase 0 baseline targets: idle repaints only when visible timer
  active, 60 fps map pan/zoom, startup to usable UI < 1 s, idle CPU ~0%, single exe
  well below Tauri bundle size and working set; run manual verification checklist
  (no screenshots).

## Phase dependencies / parallelization rules

```
Checkpoint commit (required)
  -> Wave 1: ONE OpenCode run: Phase 2 foundation + Connect (module split, command bridge, widget kit, Connect)
     -> merge/gate
       -> Wave 2: up to TWO parallel OpenCode runs in separate worktrees:
            A) Phase 3 Locations (owns screens/locations + map interactions)
            B) Phase 4 Settings + Onboarding (owns screens/settings, screens/onboarding, settings bridge extension)
       -> integrate both, run full tests, QA/review
         -> Wave 3: Phase 5 Windows shell/polish (can optionally overlap with late Wave 2 only if Phase 2 froze its main.rs hook; default: after Wave 2)
           -> Cutover + performance sign-off (single run)
```

Rules:

- **Do not parallelize Phase 2 before the scaffold/contract exists.** Today
  `main.rs`, `bridge.rs`, and `Cargo.toml` are shared by every screen; parallel
  writers will collide and each worktree only sees its own base commit.
- Hard cap: 2 concurrent OpenCode runs; never point two runs at the same worktree;
  never let an OpenCode brief use the original checkout path for writing. Verify
  `worktree <path>` printed by each `opencode run`.
- Use separate `CARGO_TARGET_DIR` per worktree if building in parallel, e.g.
  `C:\ta-nymlite-w1` and `C:\ta-nymlite-w2` (shared `C:\ta-nymlite` causes Cargo
  target locking/serialization and both could overwrite the same release exe).
  `$env:CARGO_HOME='C:\ch'` stays shared.
- Each worker commits in its own worktree and reports commit SHA, worktree path,
  diff summary, test output, and manual-check results. Do not merge automatically
  without a phase gate; Hermes may inspect/cherry-pick commits after verification, and
  any conflict resolution goes back to OpenCode.
- Use OpenCode `reviewer` (or `hard-reviewer` for security/firewall/secrets) on the
  committed diff before integration sign-off. Hermes subagents are research/QA only,
  never coders; because their worktrees start from `HEAD`, commit first.
- Current shell environment notes: fresh shells may lack `git` on PATH — refresh
  Machine+User PATH as above; core builds use `$env:CARGO_TARGET_DIR='C:\t'`,
  `$env:CARGO_HOME='C:\ch'`; UI builds use `$env:CARGO_TARGET_DIR='C:\ta-nymlite'`
  and must not overwrite `C:\ta\release\NymLite.exe`. Service install/stop/start and
  copying into `C:\Program Files\NymLite` need elevation/UAC.
- Do not take screenshots; the user verifies UI manually. Do not print or persist
  recovery phrases, secrets, or `.env` contents.

## Hermes kickoff behavior

Hermes is the outer orchestrator; OpenCode is the coding engine. Start a Hermes
session in the repo and give it the phase order above. Hermes should:

1. Read this handoff and `nymlite-desktop/README.md`; verify branch/HEAD and that
   git status is clean (checkpoint committed). If dirty, stop and report.
2. For Wave 1, launch one OpenCode build run in a new worktree with the Phase 2
   brief (goal, file ownership, frozen contract, tests, commit/report requirements).
   Use `timeout=600`; if over ~10 minutes use `background=true` + `process_manage`.
3. Verify the worktree diff and tests; report gate results and wait for approval
   before merging/starting Wave 2.
4. For Wave 2, launch two OpenCode runs concurrently (background) in separate
   worktrees with disjoint ownership and the Phase 2 contract as base. Do not start
   either until Phase 2 is on the integration branch/HEAD.
5. Integrate, retest, ask OpenCode to run reviewer/hard-reviewer on the integrated
   diff, then proceed to Phase 5 and cutover one wave at a time.
