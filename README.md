# NymLite

![NymLite connected](docs/images/connect.png)

A fast, native Windows desktop client for the [Nym](https://nym.com) network — written in Rust with egui, no webview, no embedded browser. NymLite is a lightweight frontend for the official Nym daemon (`nym-vpnd`): it gives you a decluttered Connect screen, an interactive world map for picking entry/exit locations, pinned gateways and favorites, and full control over daemon settings — at a fraction of the resource cost of a Tauri/Electron UI.

> **Requires the Nym daemon.** NymLite provides the interface; the tunnel, account, and networking are handled by Nym's official daemon service (`nym-vpnd`). If it isn't installed, NymLite offers to download the latest official installer for you — it verifies the NYM Technologies signature and release checksum before anything is installed, and only installs after your confirmation. You can also install it yourself from [nym.com/download/windows](https://nym.com/download/windows).

## Features

- **Connect** — one-click WireGuard (two-hop) or Mixnet tunnels, live route map with entry/exit markers, paced connection progress, auto-reconnect with backoff if the connection drops, and plain-language recovery actions when no fast-enough gateway is available.
- **Always-on killswitch behaviour** — while connecting, reconnecting, or in an error state the daemon blocks non-tunnel traffic, so nothing leaks during a drop. Optional **Lockdown** mode additionally blocks traffic while fully disconnected (even when NymLite is closed).
- **Locations** — wrap-around world map (drag/zoom, graticule to 72°S including Antarctica), country dots colored by gateway class, a searchable rail with regions and individual gateways, performance/load bars, favorites, and per-gateway pinning. Collapsed regions, favorites, view mode, and exit-class preference persist on disk.
- **Refresh** — rotate to a fresh exit country (never the current one, never reused within 24h), with an optional “reset used servers” mode.
- **Settings** — searchable settings surface mirroring the full daemon configuration: VPN mode, two-hop, exit class, custom DNS (+Quad9), ad blocking, IPv6, Allow LAN, split tunneling with real app icons, SOCKS5, network stats, geo-exclusion, autostart, and a local-logs viewer.
- **Local logs, detailed audit trail** — daemon config changes, tunnel transitions, command outcomes, settings changes/rollbacks, Refresh picks, and Locations applies are written to `%APPDATA%\NymLite\logs\nymlite.log` (rotating, capped).

![Locations map](docs/images/locations.png)

![Settings](docs/images/settings.png)

## Download

Grab `NymLite.exe` from the [Releases](https://github.com/kakakasnusnu/nymlite/releases) page — it's a single portable executable, no installer needed for NymLite itself. Checksums are published alongside (`SHA256SUMS.txt`).

> NymLite is unsigned, so Windows SmartScreen may show a warning on first launch (“More info → Run anyway”). The Nym daemon installer that NymLite can download for you *is* officially signed by NYM Technologies SA, and NymLite verifies that signature plus the release checksum before offering to install it.

## Build from source

This repository is the full Nym monorepo checkout; `nymlite-desktop/` depends on sibling crates (`nym-vpn-core/...`) by relative path, so clone the whole repo:

```sh
git clone https://github.com/kakakasnusnu/nymlite.git
cd nymlite/nymlite-desktop
cargo test -p nymlite-app
cargo build --release -p nymlite-app
# binary: <cargo-target-dir>/release/NymLite.exe
```

Prerequisites:

- Rust ≥ 1.85 (MSVC toolchain)
- `protoc` on PATH (protobuf codegen for the daemon RPC types)
- MinGW (`windres`) available for resources — set `$env:WINDRES` if needed
- Network access on first build (git dependencies of the Nym crates)

Release builds in CI use short cargo paths (`CARGO_HOME`/`CARGO_TARGET_DIR`) because some upstream checkout paths exceed Windows' 260-char limit — if you hit `path too long` errors locally, do the same.

## Repository layout

| Path | What it is |
|---|---|
| `nymlite-desktop/crates/nymlite-app` | The NymLite app (single `NymLite` binary) |
| `nymlite-desktop/tools/` | Asset generators (flags, world map) |
| `nym-vpn-core/crates/nym-vpn-lib-types`, `nym-vpn-proto` | Daemon RPC types used by the bridge |
| `NYMLITE.md` | Upstream Nym documentation kept from the monorepo |

## License

GPL-3.0-only — see [LICENSE](LICENSE). NymLite is an independent client and is not affiliated with or endorsed by Nym Technologies SA. The daemon and network are operated by Nym; gateway identities shown in the app come from the public Nym directory.
