# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Publish the Gateway's Core-consumer capability declaration (`internal/api/tests/fixtures/capability/consumer_declaration.json`, generated from Core's `consumer_declaration_template`) with a fail-closed validation test, and advance the `lib-conxian-core` pin to the merged `dev` commit carrying the versioned contract (`f1b6519`, Core #440).

- Align CLI-generated templates with startup secret, API-port and persistent-state contracts; require explicit image selection, keep credentials out of Compose, bind locally by default and preserve existing files/symlinks with private Unix permissions (#466, Business #1411).

### Fixed
- `conxian-cli doctor` now validates the client's actual `.env.production` (or `--env-file`) instead of the compile-time template, so a completed install can pass its own preflight; problems are reported by key only, never by value (Business #1411).
- Bind startup-secret documentation to the runtime/preflight contract, add an environment-independent contract description, and distinguish CLI configuration/liveness checks from connectivity and deployment readiness (#466; Business #1411/#1423).
- Align installer/runtime startup authentication on `API_TOKEN`, retain absence-only legacy token compatibility, and keep preflight/deployment declarations consistent without replacing current runtime behavior (#544).

### Added

- Add payment control (P16) — a payment-level maker-checker with separation of duties, a configurable approval quorum and an ordered audit trail — and reference-matched collections (P17) — deterministic per-payer references, idempotent inbound matching and a per-tenant statement. Mounted only when `PAYMENT_CONTROL_ENABLED` is set; the store is process-local and in memory (Gateway #1003).
- `conxian-cli start` launches the stack with `docker compose up` (fails closed, naming missing keys, when the install is not ready or Docker is unavailable) instead of printing instructions; `--dry-run` prints the exact command, `--foreground` runs attached (Business #1411).
- `conxian-cli status --json` emits one machine-readable object; `conxian-cli logs [--follow] [-n <lines>]` streams container logs; `conxian-cli completion bash|zsh|fish` emits a shell completion script (Business #1411).
- Create the Stitch Express hosted checkout server-side (token exchange + payment
  link, integer ZAR minor units, sanitised merchant reference) instead of a static
  redirect URL; require `STITCH_CLIENT_ID`/`STITCH_CLIENT_SECRET` when `STITCH_MODE`
  is enabled and verify Svix webhook signatures in constant time (Gateway #466;
  Business #1390).

- Consumed the immutable Core billing catalog/shared legacy rates and SDK provider-policy hardening, preserving MRR calculations and separating configuration from paid entitlement. Added golden calculation and dependency conformance checks (Business #1343/#1390).
- Offline, versioned ERP journal previews in `@conxian/client-sdk`, with exact debit/credit validation, separate asset/accounting units, source references and deterministic scope/payload digests. Previews grant no posting or verification authority.
- Implemented Bitcoin L1 Merkle Proof Verification (`verify_bitcoin_merkle_proof`) in `internal/engine/src/stacks/sbtc.rs` for sBTC peg-in/out transaction validation (G-SB3).
- Implemented SWIFT `camt.053` OData v4 ERP Webhook Callback Synchronization (Candidate T / G-TR1) in `internal/api/src/camt.rs`, providing `ODataV4CallbackPayload` serialization, `dispatch_odata_v4_webhook` HTTP callback delivery using `minreq` inside `spawn_blocking`, and full test coverage.
- Comprehensive audit and research expansion across all gaps, candidates (Candidates Q, R, S, T), and knowledge base documents (`docs/research/CANDIDATE_MATRIX.md`, `docs/research/KNOWLEDGE_MAP.md`, `docs/research/OPPORTUNITY_MAP_AND_EXPANSION.md`, and `docs/research/GAP_ANALYSIS_2026-09-06.md`).
- Added Machine Economy & DePIN peaq DLT TypeScript interfaces (`MachineIdentityPayload`, `MachineRwaAttestation`, `DePinSettlementRequest`, `DePinSettlementResponse`) and SWIFT ISO 20022 `camt.053` Bank Treasury Reporting interfaces (`Camt053StatementRequest`, `Camt053StatementResponse`) to `@conxian/schemas` (Candidates R & T).
- Expanded `@conxian/client-sdk` (`ConxianClient`) with typed API methods (`resolveMachineIdentity`, `verifyMachineRwaAttestation`, `settleDePinMachinePayment`, `generateCamt053Statement`) and added unit test coverage in `index.test.ts`.
- Added Client-Side Wasm UCV-1 Verification schemas (`WasmUcvProofPayload`, `WasmUcvVerificationResult`) to `@conxian/schemas` and implemented local zero-trust state proof verification (`verifyStateProofLocal`) in `@conxian/client-sdk` with full Vitest unit test coverage (Candidate Q).
- Implemented BRICS mBridge & CIPS Cross-Border Settlement Engine (Candidate P / G-B6 / G-FI3) featuring `MBridgeAdapter::verify_mbridge_dlt_attestation` in `internal/engine/src/brics_adapter.rs`, payload validation in `internal/compliance/src/zkc.rs`, `/api/v1/ingress/mbridge` API route, and E2E integration tests in `brics_mbridge_tests.rs`.
- Implemented Canton Daml ACS state translation adapter (`translate_canton_state` / Candidate J / G-C4) in `internal/api/src/handlers.rs` and `pkg/conxian-core`, adding Daml contract ID verification, state root hash computation via SHA-256 (`daml_contract_id` + `template_name` + optional `payload_json`), and UCR URI translation (`ucr:canton:<domain>:<contract_id>`).
- Updated `@conxian/client-sdk` and `@conxian/schemas` with `translateCantonState` and supporting TypeScript interfaces (`CantonStateTranslationRequest`, `CantonStateTranslationResponse`, `UniversalContractRef`).
- Expanded strategic research in `SOVEREIGN_SHARDING_VERIFICATION.md`, `CANTON_NETWORK_AND_MACHINE_ECONOMY_RESEARCH.md`, `CANDIDATE_MATRIX.md`, and `GAP_ANALYSIS_AND_SCORING.md` covering BitVM3 recursive proof efficiency targets, Canton Daml ACS mapping specs, and BRICS mBridge validator node requirements.
- Implemented ISO 20022 XML Schema Validation & XSD structure hardening (`validate_iso20022_xml_structure`) in `internal/compliance/src/zkc.rs` (G-FI1).
- Added XML structure, namespace verification (pacs.008, pacs.009, camt), and syntax error checks for ISO 20022 ingress normalization.
- Added comprehensive unit tests in `zkc_iso20022_tests` and updated research knowledge base (`GAP_ANALYSIS_2026-08-07.md`, `CANDIDATE_MATRIX.md`).

## [v0.1.5] - 2026-08-07

### Added

- Implemented 7 missing Python validation scripts in `scripts/` to close CI coverage gaps (CON-1322).
- Created `docs/audit/GAP_ANALYSIS_AND_SCORING.md` for prioritized risk management.
- Added `docs/research/OPPORTUNITY_MAP_AND_EXPANSION.md` covering BitVM3 and local-first verification.
