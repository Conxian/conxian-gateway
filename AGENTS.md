# Conxian Gateway: Agent Instructions (Session 58, Aug 2026)

> Capability alignment (2026-10-14): read `docs/CAPABILITY_DISCOVERY.md`. Runtime adapter registration is diagnostic; health, exact chain/network identity, operation support, provider evidence, and production qualification require separate verification. Preserve legitimate external-chain adapters and the zero-native-token boundary.

> **Archive**: `docs/archive/AGENTS_archive_session_58.md` (full session history)

## Core Philosophy
- **Sovereignty**: All code must prioritize non-custodial logic and user sovereignty.
- **Institutional Grade**: Maintain SLA-grade interfaces, high-performance async Rust, and robust error handling.
- **Compliance Pipe**: The gateway is a pass-through for compliance data (ZKC), not a storage for PII.

## Technical Standards
- **Rust Edition**: 2021, **MSRV**: 1.100.0
- **Framework**: Axum (HTTP), Tokio (Runtime)
- **Security**: Mandatory Bearer token auth for sensitive endpoints.
- **M2M authorization**: JWTs must be authorized by the method/path scope matrix in `internal/api/src/auth.rs`. Every new route added to the private, admin, or ALEX bearer-auth routers must have an explicit scope mapping and route-coverage test; unmapped routes deny JWTs. JWT/dual configuration errors must fail closed and must never downgrade to legacy auth. The contract and modes are documented in `docs/M2M_AUTHENTICATION.md`; `M2M_GATEWAY_AUTH_MODE` defaults to `legacy` and JWT/dual modes stay unactivated until the activation gate is met.
- **Observability**: Prometheus metrics and structured tracing required for all new modules.
- **Persistence**: Any stateful component must use the atomic persistence layer.

## Local-only files
- `.openhands/` holds agent memory and session state. It is gitignored and must never be staged.
- Stage explicit paths; never use `git add -A` or `git add .` in this repository. Secret scanning is a backstop, not a licence to stage everything.

## Community liquidity policy
- Community liquidity is **procured as a service**, not raised as capital. The only approved mechanism is a non-custodial Lightning channel lease (Lightning Pool / Amboss Magma) or a licensed partner, per RFC-042R (`BOS-DEC-2026-12-09-RFC042`, `conxian-business#2681`).
- No community bond, pooled commitment, fee-share, transferable receipt, principal-plus-return, or token. `internal/api/src/liquidity_lease.rs` rejects those structures by construction.
- The gateway never custodies lease funds; the counterparty keeps keys and can close the channel unilaterally. The lease surface only validates and prices; it never opens channels or moves sats.
- Professional/accredited counterparties only for fee-bearing leases until a written SA counsel opinion (`conxian-business#2682`) and, if retail is required, a licensed partner.
- `LIQUIDITY_LEASE_ENABLED` mounts the read-only policy/quote routes; default off. `LIQUIDITY_LEASE_POLICY_JSON` overrides the conservative default.

## Current State
- **Version**: v0.2.0 (Cargo.toml)
- **lib-conxian-core**: v0.3.3 line (pinned by exact full-SHA `rev` to the `dev` commit after the v0.3.3 tag; published to crates.io)
- **Dependency**: `lib-conxian-core = { git = "https://github.com/Conxian/lib-conxian-core", rev = "f1b651967b3b9dcd67cc50745207bc556bf6f3a0" }` (exact full-SHA pin; the direct-source policy prohibits `tag` declarations)
- **Rust toolchain**: 1.100.0 effective floor (workspace baseline; `rust-toolchain.toml`, `Cargo.toml` `rust-version`, and all CI workflows pin 1.100.0)

## Phase 0 state — 2026-12-09

- **#1252 closed.** `deploy.yml` (stale Render trigger) and `neon_workflow.yml` are deleted;
  `deploy-do.yml` is the only documented path to production. `lightning-coverage`,
  `liquid-e2e` and `rgb-regtest-e2e` are re-enabled; Liquid **48317969815**, RGB
  **48317975885** and Lightning (on #1267) are green. The only remaining `disabled_manually`
  record is the orphaned `secret-resolution-probe` (no workflow file; GitHub returns 404 on
  delete).
- **#1196 open (public surface only).** `/openapi.json` covers **39 of 133** mounted operations.
  The agent surface is generated from `internal/api/src/route_registry.rs`: the router mounts
  via `mount_all` and `discovery.rs` calls `extend_openapi`. The remaining 77 are the private
  institutional/admin/root surface; the owner decided they stay in private repositories for now
  (private doc: `conxian-business/docs/api/PRIVATE_GATEWAY_SURFACE_2026_12_09.md`). Do not
  publish private routes in the public document; migrate the remaining public operations to the
  registry instead. The private draft now has 60 typed and 17 raw operations with static schema
  evidence and 21 live non-production HTTP cases (7 positive, 8 negative, 5 JWT scope, 1 x402
  fail-closed); a production tenant run, paid x402 journey and partner acceptance remain missing,
  so every private operation stays `not-qualified`. Evidence:
  `conxian-business/docs/api/PRIVATE_GATEWAY_QUALIFICATION_2026_12_09.md`.
- **#1193 closed.** Config-gated groups are no longer advertised as mounted.
- **Verification:** `cargo clippy`, `cargo fmt --check`, `cargo test` and the workflow YAML
  parse check are the gates for any change here. Production deploy is `workflow_dispatch` only.

## Architecture
The `conxian_core` crate alias maps to `lib-conxian-core` v0.3.3 via Cargo.toml. Use `conxian_core::` as the import prefix throughout gateway code.

## Module Map
- `/cmd/gateway`: Entry point, configuration, and wiring.
- `/internal/engine`: Blockchain listeners and RPC clients.
- `/internal/api`: REST interface, handlers, and auth middleware.
- `/internal/compliance`: ZKC (Zero-Knowledge Compliance) and MVCR logic.
- `/pkg/conxian-core`: Shared models, error types, and persistence logic.

## Verification Protocol
Before submitting changes:
1. `cargo clippy --workspace --all-targets --all-features -- -D warnings`
2. `cargo fmt --all -- --check`
3. `cargo test --workspace && cargo test --workspace --features mock-integrations`
4. `./scripts/mcp_test_runner.sh --test wiremock_simulation_tests`
5. `pnpm install && pnpm build && pnpm test`
6. `GET /api/v1/health` returns HTTP 200 with `{"status":"ok"}`
7. `python3 scripts/verify_contamination_guard.py`

## API Virtualization, WireMock & Chaos Testing Conventions
- **Stateful API Virtualization**: Use `wiremock` (`MockServer`) following WireMock Cloud / Proxymock methodologies to virtualize external financial and blockchain dependencies (e.g. ISO 20022 clearing gateways, X402 settlement LND nodes, World ID, Web3.bio).
- **Proxymock / WireMock Scenarios**: External mock dependencies must model stateful transitions (`IN_FLIGHT` -> `CLEARED`, or invoice creation -> settlement preimage receipt) using scenario state machines.
- **ISO 20022 (pacs.008) Pathways**: Test FI-to-FI Customer Credit Transfer XML generation (`pacs.008.001.08`) and stateful clearing verification via WireMock virtualized clearing networks.
- **X402 Settlement Middleware**: Test protected capability endpoints (`/api/v1/canton/cbtc/verify`, `/api/v1/dlc/bond`, `/api/v1/dlc/cet`, `/api/v1/m2m/settle`) against virtualized Lightning / Settlement backends with header validation (`x-402-payment`, `payment-required`, `payment-signature`).
- **Chaos Fault Injection**: Test suites MUST simulate failure modes:
  - **Server Faults**: HTTP 500 Internal Server Error injection asserting gateway error propagation (e.g., HTTP 503 `lightning_backend_unavailable`).
  - **High Latency**: Network lag delay injection (e.g., 1500ms delay) asserting timeout handling (e.g., HTTP 504 `lightning_backend_timeout`).
  - **Rate Limiting**: HTTP 429 Too Many Requests response handling.
- **Model Context Protocol (MCP) Execution**: Use `scripts/mcp_test_runner.sh` for agentic test runner execution:
  - Command: `./scripts/mcp_test_runner.sh --test wiremock_simulation_tests`
  - Output: Structured JSON containing execution status, pass/fail test counts, duration, and exit code.

## CI/CD Pipelines
- **rust-ci.yml**: Format, clippy, test (incl. mock-integrations), release build.
- **lightning-coverage.yml**: Lightning scoped coverage gate (≥90%).
- **cargo-audit.yml**: Weekly dependency audit.
- **secret-scan.yml**: Gitleaks secret scanning.
- **node-ci.yml**: TypeScript build + vitest across all Node workspaces.
- **release.yml**: Tag-triggered, fail-closed GitHub Release with production Gateway archive, checksum manifest, CycloneDX 1.5 SBOM, SLSA provenance subjects, and protected publication job.
- **container-init.yml**: startup preflight, conditional deploy-declaration guard, locked release image build, init/auth/state-ownership/restart smoke test. Re-enabled 2026-12-07 (#1201) after a stale step was removed; it must keep passing, not merely exist.
- **liquid-e2e.yml**: Elements peg-in/peg-out harness; runs on PR/push to `dev`, `staged`, `main` and on dispatch.
- **rgb-regtest-e2e.yml**: Bitcoin-signed RGB transition proof; runs on PR/push to `dev`, `staged`, `main` and on dispatch.
- **deploy-do.yml**: the only path that changes production. Builds on the runner, installs the binary over SSH, restarts `conxian-gateway.service`, smoke-checks, and publishes the deployment manifest. `workflow_dispatch` only, so promotion to `main` does not deploy by itself.

### A disabled workflow is not a control
A workflow left in `disabled_manually` produces no check run. In the UI it looks like a gate; in practice it reports nothing, so a red build can sit unnoticed for weeks — that is how `container-init.yml` failed five runs in a row before #1201. Either keep a workflow enabled and passing, or delete it and move what it checked somewhere that runs. Never treat a disabled workflow as coverage.

Resolved 2026-12-09 (#1252): `deploy.yml` (stale Render trigger) and `neon_workflow.yml` (stock Neon branch helper) were deleted, so `deploy-do.yml` is the only path to production. `lightning-coverage.yml`, `liquid-e2e.yml` and `rgb-regtest-e2e.yml` were re-enabled and pass. `secret-resolution-probe` has no workflow file on `main` or `dev`; its orphaned `disabled_manually` record cannot be deleted with the available credentials (GitHub returns 404), so it is recorded here and is not treated as a control.
