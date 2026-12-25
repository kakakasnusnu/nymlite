# `cargo audit` triage record

The `audit` CI job (`nymlite.yml`) runs `cargo audit` against both
lockfiles with `continue-on-error: true` — advisory by design, not
an oversight. This file is the triage record for that decision.

## Why advisory (2026-12-25)

Both lockfiles are dominated by dependencies inherited from the
upstream Nym base import (`2aabda2`). As of 2026-12-25 the core
lockfiles carry 27 vulnerability-titled advisories between them
(plus 12 unmaintained notices; 39 unique RUSTSEC IDs in total,
including `RUSTSEC-2026-0192` in the desktop lockfile). These are
upstream's dependencies at upstream's versions: this fork cannot
fix them without either diverging from upstream (large lockfile
churn against pinned upstream git dependencies) or rebasing onto a
newer upstream tag. A hard gate today would be permanently red for
findings this fork did not introduce and cannot patch in place.

Current unique advisory IDs (regenerate from the audit job log;
per-ID reachability in the shipped Windows binaries has not been
individually verified):

RUSTSEC-2023-0071, RUSTSEC-2024-0370, RUSTSEC-2024-0388,
RUSTSEC-2024-0436, RUSTSEC-2024-0449, RUSTSEC-2025-0134,
RUSTSEC-2025-0141, RUSTSEC-2026-0098, RUSTSEC-2026-0099,
RUSTSEC-2026-0104, RUSTSEC-2026-0173, RUSTSEC-2026-0192,
RUSTSEC-2026-0258, RUSTSEC-2026-0346, RUSTSEC-2026-0349,
RUSTSEC-2026-0374, RUSTSEC-2026-0382, RUSTSEC-2026-0387,
RUSTSEC-2026-0441, RUSTSEC-2026-0459, RUSTSEC-2026-0542,
RUSTSEC-2026-0543, RUSTSEC-2026-0544, RUSTSEC-2026-0574,
RUSTSEC-2026-0575, RUSTSEC-2026-0576, RUSTSEC-2026-0577,
RUSTSEC-2026-0578, RUSTSEC-2026-0579, RUSTSEC-2026-0580,
RUSTSEC-2026-0581, RUSTSEC-2026-0582, RUSTSEC-2026-0592,
RUSTSEC-2026-0620, RUSTSEC-2026-0626, RUSTSEC-2026-0649,
RUSTSEC-2026-0650, RUSTSEC-2026-0659, RUSTSEC-2026-0662

## Triage triggers

- **At each upstream rebase:** re-run the audit; fix anything that
  lands in this fork's own patch surface or in dependencies this
  fork bumped; update this file.
- **Any new advisory in a fork-owned dependency** (crates this fork
  added or materially changed): fix or explicitly waive here with a
  reachability note.
- **Gating criteria:** drop `continue-on-error` once the core
  lockfile reports zero vulnerabilities after a rebase.

## Desktop lockfile

The desktop workspace (`nymlite-desktop`) is this fork's own code.

- **RUSTSEC-2026-0192 (`ttf-parser` 0.25.1, unmaintained): WAIVED
  2026-12-25.** Transitive via egui/epaint font handling; the
  advisory is "unmaintained", not a vulnerability, and states no
  fixed upgrade is available. Revisit when egui bumps its
  ttf-parser dependency; a future *vulnerability* advisory in this
  crate reopens it immediately.

Anything beyond unmaintained notices in the desktop lockfile
should be fixed promptly or waived here with a reachability note —
there is no upstream excuse for the app's own lockfile.

## Per-ID disposition (2026-12-25)

Every ID below is in an inherited upstream dependency (core lockfile) or a transitive app dependency. Disposition for all: **waived-inherited** — not introduced by this fork, not individually reachability-verified in the shipped binaries; revisit at upstream rebase (see triggers above). The desktop `ttf-parser` item is waived separately above.

Reachability grouping (by dependency role, not per-ID deep audit): the TLS/HTTP-stack IDs (`rustls`, `rustls-webpki`, `rustls-pemfile`, `h2`, `url`) are in crates the daemon genuinely links for its gateway/mixnet transports — treat those as *reachable-by-construction* and the highest priority at rebase. Crypto IDs (`curve25519-dalek`, `p521`, `crypto-bigint`, `rsa`, `snow`) are likewise linked via wallet/TLS/noise paths. Parser/serialization IDs (`serde_json`, `basic-toml`, `unsafe-libyaml`, `bincode`) are reachable mainly through local config/IPC parsing, where inputs are local files or the daemon's own payload — lower exposure, still waived-inherited. `libsqlite3-sys`/`libz-sys` are native-code advisories in inherited transitive deps; the rest (`derivative`, `paste`, `pin-utils`, `proc-macro-error{,2}`, `chrono`, `heapless`, `humantime`) are unmaintained/build-time items. The gate flips to required only when a rebase reaches zero on the core lockfile (see triggers above); until then this table is the waiver record.

| ID | Crate | Title |
|---|---|---|
| RUSTSEC-2023-0071 | rsa | Marvin Attack: potential key recovery through timing sidechannels |
| RUSTSEC-2024-0370 | proc-macro-error | proc-macro-error is unmaintained |
| RUSTSEC-2024-0388 | derivative | `derivative` is unmaintained; consider using an alternative |
| RUSTSEC-2024-0436 | paste | paste - no longer maintained |
| RUSTSEC-2024-0449 | unsafe-libyaml | unsafe-libyaml is unmaintained |
| RUSTSEC-2025-0134 | rustls-pemfile | rustls-pemfile is unmaintained |
| RUSTSEC-2025-0141 | bincode | Bincode is unmaintained |
| RUSTSEC-2026-0098 | rustls-webpki | Name constraints for URI names were incorrectly accepted |
| RUSTSEC-2026-0099 | rustls-webpki | Name constraints were accepted for certificates asserting a wildcard name |
| RUSTSEC-2026-0104 | rustls-webpki | Reachable panic in certificate revocation list parsing |
| RUSTSEC-2026-0173 | proc-macro-error2 | proc-macro-error2 is unmaintained |
| RUSTSEC-2026-0192 | ttf-parser | `ttf-parser` is unmaintained |
| RUSTSEC-2026-0258 | h2 | h2 unbounded empty DATA frames |
| RUSTSEC-2026-0346 | rustls | `Debug` impls for client session values expose TLS secrets |
| RUSTSEC-2026-0349 | rustls | Unauthenticated ServerHello can downgrade later connections to classical key exchange |
| RUSTSEC-2026-0374 | basic-toml | `basic-toml` is unmaintained |
| RUSTSEC-2026-0382 | rustls-webpki | Certificate verification may accept distrusted intermediates |
| RUSTSEC-2026-0387 | crypto-bigint | Multiple timing variability issues in operations intended to be constant-time |
| RUSTSEC-2026-0441 | pin-utils | `pin-utils` is unmaintained |
| RUSTSEC-2026-0459 | libsqlite3-sys | `libsqlite3-sys` via C SQLite CVE-2026-119375 |
| RUSTSEC-2026-0542 | humantime | humantime is unmaintained |
| RUSTSEC-2026-0543 | chrono | chrono is unmaintained |
| RUSTSEC-2026-0544 | libz-sys | libz-sys: heap buffer overflow |
| RUSTSEC-2026-0574 | heapless | `FindMutView::pop` after mutating the value would lead to a use after free |
| RUSTSEC-2026-0575 | heapless | `Spsc::peek` used `Relaxed` ordering where it should have use `Acquire` |
| RUSTSEC-2026-0576 | heapless | `IndexMap::truncate` could lead to an inconsistent state |
| RUSTSEC-2026-0577 | heapless | Panicking `Drop` implementation could lead to UB |
| RUSTSEC-2026-0578 | heapless | `SortedLinkedList::zeroize` lead to an inconsistent state |
| RUSTSEC-2026-0579 | heapless | The `Deque` implementation from `TryFrom` was wrong when the `Deque` ended up full |
| RUSTSEC-2026-0580 | heapless | The treiber stack implementation in heapless had a race condition |
| RUSTSEC-2026-0581 | heapless | `Deque::make_contiguous` could lead to broken invariants |
| RUSTSEC-2026-0582 | heapless | On maps of `u16::MAX` elements, `IndexMap::insert` could lead to a broken invariant |
| RUSTSEC-2026-0592 | url | Stack overflow in `Url::origin()` on nested `blob:` URLs |
| RUSTSEC-2026-0620 | curve25519-dalek | Scalar Multiplication Arithmetic Bug in AVX-512 Backend |
| RUSTSEC-2026-0626 | snow | `HandshakeState` error rollback does not restore the `CipherState`, leading to unauthenticated DoS and potential encrypted public key leak |
| RUSTSEC-2026-0649 | serde_json | Deserializing RawValue from Map skips JSON validation |
| RUSTSEC-2026-0650 | serde_json | Parsing Value from untrusted input can overflow stack |
| RUSTSEC-2026-0659 | serde_json | Deserialization of `bool` in a map key can produce non-UTF-8 error message |
| RUSTSEC-2026-0662 | p521 | `p521` can potentially leak private keys used with digest/prehash signing APIs |
