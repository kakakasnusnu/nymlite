# NymLite

A fast, native Windows client for the [Nym](https://nym.com) network — Rust + egui, no webview. A lightweight frontend for the `nym-vpnd` daemon service: decluttered Connect screen, interactive world map, pinned gateways, full daemon settings.

> Forked from [nymtech/nym-vpn-client](https://github.com/nymtech/nym-vpn-client) at tag `nym-vpn-v2026.18.1` (core trimmed to the daemon crates we build on). See [`NYMLITE.md`](NYMLITE.md) and [`docs/patch-queue.md`](docs/patch-queue.md).

![NymLite connected](docs/images/connect.png)

**Requires the daemon.** NymLite is the interface; `nym-vpnd` handles the tunnel. Setup installs the bundled daemon payload (built from this repo's `nym-vpn-core` with NymLite's Lockdown/datacenter-exit patches; ancillary files like the split-tunnel driver are upstream-signed). Every file is SHA-256-verified before install — no download, no official Nym GUI app. The daemon only accepts RPCs from NymLite (or the bundled `nym-vpnc.exe` CLI) installed next to it under `%ProgramFiles%`.

## Features

- **Connect** — one-click WireGuard (two-hop) or Mixnet tunnels, live route map, auto-reconnect with backoff.
- **Killswitch behaviour** — traffic blocked while connecting/reconnecting/in error states; optional **Lockdown** mode also blocks while disconnected.
- **Locations** — world map with country dots, searchable gateway rail, favorites, pinning, exit-class preference.
- **Refresh** — rotate to a fresh exit country (no repeats within 24h).
- **Settings** — full daemon config: VPN mode, two-hop, exit class, custom DNS, ad blocking, IPv6, Allow LAN, split tunneling, SOCKS5, autostart, local-logs viewer.

![Locations map](docs/images/locations.png)

![Settings](docs/images/settings.png)

## Download

Get `NymLite_<version>_x64-setup.exe` from [Releases](https://github.com/kakakasnusnu/nymlite/releases) and run it (elevated; installs app + daemon service, optional shortcuts, auto-launches on finish). Checksums in `SHA256SUMS.txt`.

> Unsigned build — SmartScreen may warn ("More info → Run anyway"). See [`SECURITY.md`](SECURITY.md).

## Build from source

```sh
git clone https://github.com/kakakasnusnu/nymlite.git
cd nymlite/nymlite-desktop
cargo test -p nymlite-app
cargo build --release -p nymlite-app
# binary: <cargo-target-dir>/release/NymLite.exe
```

Prerequisites: Rust (repo `rust-toolchain.toml` pins the CI toolchain; MSRV 1.97), `protoc`, MinGW `windres` if needed, network on first build. Local builds embed the committed `nymlite-desktop/tools/daemon/daemon-payload.zip` — after changing `nym-vpn-core`, rebuild it (`pwsh tools\daemon\build-payload.ps1` from `nymlite-desktop/`); the release workflow always rebuilds from source. Use short `CARGO_HOME`/`CARGO_TARGET_DIR` paths if you hit Windows path-length errors.

## Repository layout

| Path | What it is |
|---|---|
| `nymlite-desktop/crates/nymlite-app` | The NymLite app (single `NymLite` binary) |
| `nymlite-desktop/tools/` | Asset generators (flags, world map) |
| `nym-vpn-core/crates/nym-vpn-lib-types`, `nym-vpn-proto` | Daemon RPC types used by the bridge |
| `NYMLITE.md` | Fork notes and core patch list |

## License

GPL-3.0-only — see [LICENSE](LICENSE). Independent client, not affiliated with Nym Technologies SA. The daemon and network are operated by Nym.
