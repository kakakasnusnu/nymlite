# Third-party notices

NymLite is GPL-3.0-only (see `LICENSE`). Redistributed third-party
binaries in the bundled daemon payload (`nymlite-desktop/tools/daemon/daemon-payload.zip`):

- **nym-vpnd.exe** — built from `nym-vpn-core` in this repository
  (GPL-3.0-only, upstream Nym Technologies SA code with NymLite
  patches; see `NYMLITE.md`).
- **nym-socks5-proxy.exe, libwg.dll, winfw.dll** — upstream Nym
  Technologies SA binaries from the official `NymVPN_2026.18.0`
  installer payload (GPL-3.0-only).
- **wintun.dll** — WireGuard LLC, MIT license.
- **nymvpn-split-tunnel.sys/.cat/.inf** — upstream Nym signed
  split-tunnel driver, reused verbatim (drivers require WHQL
  signing, which NymLite does not perform).
- **concrt140.dll, msvcp140*.dll, vccorlib140.dll,
  vcruntime140*.dll** — Microsoft Visual C++ Redistributable
  binaries, redistributed under Microsoft's VC++ redistribution
  terms.
