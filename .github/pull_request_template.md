## What & why

<!-- One paragraph: what changes and why. Link the issue/TODO if any. -->

## Surface touched

- [ ] Desktop app (`nymlite-desktop/`)
- [ ] Daemon core, patched crates (`nym-vpn-core/` — see `docs/patch-queue.md`)
- [ ] Installer / daemon payload (`installer/`, `tools/daemon/`)
- [ ] CI / workflows (`.github/`)

## Verification

- [ ] `cargo fmt --check` clean (app and any touched core crate)
- [ ] `cargo test --locked -p nymlite-app` green
- [ ] Core crates touched: their test suites pass (CI `core-test` job)
- [ ] If the payload changed: zip contents hash-match the manifest
      (`bundled_zip_contents_match_manifest`) and the daemon was built
      `--release` via `tools/daemon/build-payload.ps1`
- [ ] Manual smoke (connect/disconnect, installer or `--install-daemon` where relevant)

## Notes

<!-- Anything reviewers should know: behaviour changes, rollout, known limitations. -->
