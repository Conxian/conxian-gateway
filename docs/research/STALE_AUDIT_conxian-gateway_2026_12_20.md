# Stale-claim audit — conxian-gateway (session 1 of 16)

> **Date:** 2026-12-20 | **Commit:** `3026ca6` | **Method:** current-facing docs vs code
> **Scope:** README, SECURITY, SUPPORT, TERMS, PRIVACY, RELEASE, PRD, AGENTS,
> `docs/CROSS_REPO_STATUS.md`, `docker-compose.yml`
> **Excluded by design:** dated `SESSION_SUMMARY_*`, `docs/audit/*` history, `docs/archive/*`,
> `CHANGELOG.md` history — these are records, not current-state claims.

## Verdicts

| # | Claim | Source | Code evidence | Verdict | Action |
|:--|:---|:---|:---|:---|:---|
| 1 | "Version v0.1.5" | README badge + status, SECURITY, AGENTS, RELEASE, CROSS_REPO_STATUS | `Cargo.toml` 0.2.0; `CHANGELOG.md` 0.2.0 (2026-12-17) | **Stale** | Fixed to 0.2.0 |
| 2 | "Settlement verifier unconfigured, returns `VerifierUnavailable`, #1116" | README Purpose | `internal/compliance/src/zkc.rs:156` `verify_bitvm_attestation` + `BITVM_TRUSTED_VERIFIERS`; #1116 closed 2026-12-01 | **Stale** | Rewritten to attestation-gated |
| 3 | "Live: Rootstock and Citrea adapter health + unsigned-tx preparation" | README Purpose | `internal/engine/src/ntt/rootstock_adapter.rs`, `citrea_adapter.rs` | Accurate | — |
| 4 | "NWC relay live" | README Purpose | `route_registry.rs:345` `ManagedKey`, `Availability::Live` | Accurate (managed tier) | — |
| 5 | "RWA revenue verification live" | README Purpose | `handlers.rs:2536`, `route_registry.rs:356` | Accurate | — |
| 6 | "Automated RBF/CPFP fee-bumping" | README Core Capabilities | `mempool_orchestrator.rs:274` uses `decide_fee_bump` | Accurate (engine policy) | — |
| 7 | "Identity bridge BNS/ENS/World ID" | README Core Capabilities | `internal/compliance/src/identity.rs` | Accurate | — |
| 8 | "ISO 20022 pacs.008 egress" | README Core Capabilities | `zkc.rs:606` `format_iso20022_pacs008_v8` | Accurate | — |
| 9 | "Payment Control off by default" | README | `payment_control.rs:960` gate `PAYMENT_CONTROL_ENABLED` | Accurate | — |
| 10 | "M2M JWT/dual not active until enabled" | README | `M2M_GATEWAY_AUTH_MODE` defaults to `legacy` | Accurate | — |
| 11 | "R28 Production Fiat On-Ramp complete" | PRD | Provider modes disabled by default; credentials required; #466 | Overstated | Annotated |
| 12 | "No SLA on public repos" | README_SLA_SNIPPET, SUPPORT | Consistent | Accurate | — |

## Unverifiable without runtime (tracked, not edited)

- Hosted deployment and provider connectivity acceptance (#466) — needs current receipts.
- Provider modes (Ramp, Stitch, Ozow, Alchemy Pay, Banxa, Infobip) — need credentials.
- Multi-replica commercial readiness — shared rate-limit/audit sink landed (#1396), but no load
  evidence in this repo.

## Fixed in this PR

- README: badge and status → v0.2.0; settlement paragraph → `verify_bitvm_attestation` +
  `BITVM_TRUSTED_VERIFIERS`, #975.
- SECURITY: supported versions → v0.2.0 active, v0.1.5 EOL.
- AGENTS: version → v0.2.0.
- RELEASE: `VERSION=0.2.0` (2 places).
- `docs/CROSS_REPO_STATUS.md`: baseline → v0.2.0, gateway → v0.2.0, date → 2026-12-20.
- PRD: R28 annotated (code complete, production acceptance under #466).
- `docs/CONXIAN_MASTER_RECONNAISSANCE_REPORT.md`: historical-snapshot note.

## Tag verification (2026-12-20)

- Source `Cargo.toml` is `0.2.0`; the latest existing tag is **v0.1.5**. There is no `v0.2.0`
  tag yet, so the security support table now says `main` (Cargo.toml `0.2.0`; `v0.2.0` tag
  pending) rather than claiming a `v0.2.0` release.

## Next session

Queue: `conxius-platform` (L3 orchestration), then `conxian-nexus`, `conxius-enclave-sdk`,
`conxius-wallet`, `conxian_market`, `lib-conxian-core`, `conxian-business`, the three sites,
`.github`, `.github-private`, `conxian-tenant0-access`, `dual-spiral-research-extension`,
`governance-provider`.
