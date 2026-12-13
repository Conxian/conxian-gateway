# DLC runtime conformance (feature `dlc-runtime`)

Gateway #729 promotes the proven Stage 1 adaptor-signature fixture from
`experiments/dlc-stage0/rust-dlc-probe` into a feature-gated path inside the
Gateway workspace. This is a construction and conformance proof, not a live
bond or settlement rail.

## What is built

- `internal/engine/src/bitcoin/dlc_runtime.rs` — the lifted fixture, compiled
  only under `#[cfg(feature = "dlc-runtime")]`. It builds a deterministic
  enumerated-contract offer/accept/sign flow, synthetic funding, two CETs, and a
  refund transaction, then verifies funding/CET/refund signatures, message round
  trips, and 13 fail-closed rejection cases.
- `internal/engine/tests/dlc_runtime_conformance.rs` — pins the fixture's
  funding/CET/refund txids, final contract id, canonical digest, and message
  hashes, and asserts determinism across runs.
- `.github/workflows/dlc-runtime-conformance.yml` — runs the feature tests in a
  dedicated workflow so the default workspace build stays free of the pinned
  DLC dependency stack.

## Boundaries

- Fixed test-only keys and synthetic native-P2WPKH previous outputs.
- No wallet, oracle feed, network, persistence, custody, or broadcast.
- `POST /api/v1/dlc/bond` stays **501 not configured**. The handler has no
  orchestrator and the fail-closed response is regression-tested, so enabling
  the feature cannot make the endpoint advertise a capability it lacks.

## Pinned dependencies

`dlc` and `dlc-messages` are pinned to `8e6a75fbc9685e6eafa348edd45a793fcb63fa4d`
(`dlc 0.8.0`). That stack requires `lightning 0.0.125`, which fails to compile
on Rust 1.100 with `error[E0277]: the trait bound '!: Readable' is not
satisfied` (rust-lang/rust#148922). `vendor/lightning` is the published
`0.0.125` crate with one added type annotation pinning an otherwise-unused
marker to `Option<()>`.

The `[patch.crates-io]` entry only takes effect when the optional DLC
dependencies are in the graph, so the default build is unchanged.

**Removal condition:** drop `vendor/lightning` and the patch when `rust-dlc`
tracks a `lightning` release that builds on Rust >= 1.90.

`scripts/dependency_alignment_baseline.json` records the three duplicate
packages this pin introduces (`lightning` 0.0.125, `lightning-invoice` 0.32.0,
`lightning-types` 0.1.0) with the same removal condition. The default build
still resolves `lightning` 0.2.8 for `lib-conxian-core`; the patch only
satisfies the exact `0.0.125` requirement from `dlc`.

## Commands

```sh
cargo test -p conxian_engine --features dlc-runtime --lib bitcoin::dlc_runtime
cargo test -p conxian_engine --features dlc-runtime --test dlc_runtime_conformance
cargo clippy -p conxian_engine --features dlc-runtime --all-targets -- -D warnings
```

## Not in scope

Real-funds funding, lifecycle broadcast, and a production oracle feed remain in
#796 and #1299. Market `dlcCetAvailable`/`createDlcBond` should only switch to a
capability probe once a live round-trip exists, not on this conformance path.
