# Conxian Gateway: Institutional Compliance Pipe

Institutional-grade middleware bridging Bitcoin/Stacks state logic with enterprise compliance, featuring mathematically verifiable state proofs and ZK-compliant auditing.

## 1. Vision & Strategy
Conxian is designed to capture the Total Addressable Market (TAM) of Bitcoin-native liquidity ($10B+), moving beyond the initial Stacks Serviceable Addressable Market (SAM).

### Industry Enhancement Pillars
- **A. sBTC "Suction" Pattern (research only)**: A proposed BTC-to-sBTC adoption hypothesis; no incentive, live SYI, or treasury value is active. Provider-backed qualification remains open under Gateway #880.
- **B. BitVM & DLC Bonds (planned/research)**: Target trustless cross-chain state verification and non-custodial Bitcoin debt; DLC implementation and production readiness remain gated by [`docs/research/DLC_ECOSYSTEM_AND_MAINNET_EVIDENCE.md`](docs/research/DLC_ECOSYSTEM_AND_MAINNET_EVIDENCE.md).
- **C. Institutional ISO 20022 Egress**: Banking-standard messaging (pacs.008) for legacy egress.
- **D. Workload Identity Federation (WIF)**: TEE-based agent authentication without static keys.

## 2. Requirements Tracking
- [x] R1: Rust Workspace Initialization (Status: Complete)
- [x] R2: Bitcoin State Engine Porting (Status: Complete)
- [x] R3: Stacks State Engine Porting (Status: Complete)
- [x] R4: Institutional API & Auth Porting (Status: Complete)
- [x] R5: ZKC Module Implementation (Status: Enhanced)
- [x] R6: Audit-Ready Cleanliness (Status: Complete)
- [x] R7: Robustness & Graceful Shutdown (Status: Complete)
- [x] R8: Core Library Alignment (Status: Complete)
- [x] R9: Unified ZKC API (Status: Complete)
- [x] R10: Basic Metrics Support (Status: Complete)
- [x] R11: Persistence Support (Status: Complete)
- [x] R12: Enhanced Stacks RPC (Status: Complete)
- [x] R13: Uptime and Enhanced Metrics (Status: Complete)
- [x] R14: Atomic Persistence (Status: Complete)
- [x] R15: Cross-Chain State Referencing (Status: Complete)
- [x] R16: Enhanced Health Monitoring (Status: Complete)
- [x] R17: Detailed API Metrics (Status: Complete)
- [x] R18: Configurable Sync Intervals (Status: Complete)
- [x] R19: Stale Sync Detection & Observability (Status: Complete)
- [x] R20: ZKML Verification Support (Status: Complete)
- [x] R21: MVCR Generation (Status: Complete)
- [ ] R22: Institutional Treasury Monitoring (Status: disabled; provider-qualified balances, yield, and FX evidence are unavailable; Gateway #880)
- [ ] R23: TAM-Capture Strategy Implementation (Status: research-only; no production TAM, liquidity-growth, or yield values are published)
- [x] R24: WIF Identity Exchange (Status: Complete)
- [x] R25: ISO 20022 Egress Support (Status: Complete)
- [x] R26: BitVM Attestation Verification (Status: Complete)
- [x] R27: Fiat Webhook Verification (Status: Complete)
- [x] R28: Production Fiat On-Ramp Integration (Status: Code complete; provider modes are disabled by default and production acceptance remains under #466)
- [x] R29: Global Stateless OTP Messaging (Status: Complete)
- [x] R30: Specialized NTT Relayer Deployment (Status: Complete)
- [x] R31: Conxian Job Card Schema (CJCS) v2.0 Integration (Status: Complete)
- [ ] R32: BitVM2-Backed Job Card Settlement Verification (Status: Fail-closed/unavailable pending a reviewed cryptographic verifier; tracked as research-only in #189)
- [x] R33: Institutional OData v4 ERP Sync (Status: Complete)
- [x] R34: Advanced Axum Observability & Latency Tracking (Status: Complete)
- [x] R35: Canonical Portfolio Mapping (Status: Complete)
- [x] R36: Industrial Intent & x402 Alignment (Status: Complete)
- [ ] R37: Structured Finance Tranche Implementation (Status: legacy simulation only; no live tranche allocation, yield distribution, or tax calculation is qualified)
- [x] R38: Phase 7 Sovereign Labor & Sharding Verification (Status: Complete)
- [x] R39: Network Promotion Policy (dev -> main) Integration (Status: Complete)
- [ ] R40: BitVM3 Adapter — Garbled Circuits & Recursive Proof Verification (Status: Research-only structural placeholder; fail-closed pending a stable BitVM3/GC SDK, audit, and verified production deployment. Tracked in #189.)

## 3. Progress Log
- 2026-02-13: Initialized workspace structure.
- 2026-03-22: Sovereign/Institutional Realignment (Jules).
- 2026-03-23: Industry Enhancement Upgrade (Jules):
    - Implemented BitVM attestation verification for trustless state layer.
    - Added ISO 20022 Egress (pacs.008) for institutional banking alignment.
    - Integrated Workload Identity Federation (WIF) for TEE-based enclave authentication.
    - Added a historical sBTC "Suction" and SYI simulation; it was not provider-qualified and was disabled under Gateway #880 on 2026-11-11.
- 2026-03-24: Fiat Gateway Implementation (Jules):
    - Implemented FiatRouter with production-grade Ramp Network, Stitch, Ozow, Alchemy Pay, and Banxa integrations.
    - Added HMAC-SHA256 signature verification for authenticated webhooks.
- 2026-03-25: A2P & NTT Enhancement (Jules):
    - Implemented Infobip integration and hardened stateless OTP verification in A2pRouter.
    - Deployed specialized NTT Relayer for sovereign bridging of native token transfers.
- 2026-03-26: Institutional Hardening & CJCS v2.0 (Jules):
    - Refactored API layer to use dependency injection via `AppState`, removing hardcoded mocks.
    - Integrated CJCS v2.0 JSON-LD into core SDK for labor orchestration.
    - Added the BitVM2 Job Card settlement API boundary; it now fails closed with HTTP 501 and does not persist a Job Card until a reviewed cryptographic verifier is available (#189).
- 2026-04-10: Mainnet Alignment & Production Readiness (Jules):
    - Implemented SovereignCommit hooks for Tableland migration (CON-329).
     - Added simulated TAM/SYI metrics; these were not production evidence and are now disabled under Gateway #880.
    - Established mandatory TERMS.md and PRIVACY.md institutional documentation.
    - Created canonical portfolio map and repository inventory (CON-468/CON-410).
    - Added the ALEX read-only/shadow quote and swap surfaces; production settlement remains blocked by the evidence gate in [`docs/research/ALEX_SETTLEMENT_EVIDENCE_AND_GATE_2026-07-22.md`](docs/research/ALEX_SETTLEMENT_EVIDENCE_AND_GATE_2026-07-22.md).
    - Integrated maintainer-controlled bounty payout toggle (CON-230).
    - Implemented Industrial Intent (x402) metadata and structured finance tranches (CON-451/CON-452).
    - Hardened security boundaries and aligned system wallets with mainnet prefixes (CON-208).
- 2026-04-15: Full Functional Consolidation (Jules):
    - Completed Stacks BNS resolution via `call_read_only` in `IdentityManager`.
    - Hardened the ALEX path to expose unsigned preparation only when an exact helper is explicitly configured; signer, broadcast, receipt, and reconciliation remain disabled.
    - Implemented production-grade Infobip SMS egress in `A2pRouter`.
    - Harmonized `AppState` dependency injection for BNS-capable `IdentityManager`.
    - Verified shared service boundaries while retaining ALEX in read-only/shadow mode; ALEX production readiness is not implied.

- 2026-04-24: Full System Review, Repair, and Alignment (Jules):
    - Remediated contamination guard failures by replacing simulated identifiers across the codebase.
    - Implemented ZKML-backed Guardian Attestation verification in ZkcVerifier.
    - Enhanced ISO 20022 support with pacs.008 payment generation from Job Cards.
    - Standardized release hygiene and validated workspace-wide version consistency.
    - Aligned all documentation with v1.9.2 standards.

## 2026-11-11 Treasury evidence correction

Gateway #880 records that the deployed treasury monitor previously used an
unverified ALEX quote, a fixed fallback proxy, hard-coded balances, simulated
liquidity growth, fixed tranche/yield assumptions, and synthetic FX values.
That implementation is not a financial or provider observation. The monitor
and public-facing treasury values are disabled; APIs return an explicit
unavailable state and omit unqualified Prometheus series. Historical entries
above describe code that existed at the time, not current production capability.

Reactivation requires a verified provider and network, exact asset pair and
units, source timestamp and freshness bounds, provenance, accounting semantics,
failure behavior, and independent operational acceptance. No signer,
settlement, payment, custody, or treasury allocation is enabled by this work.

## 4. Technical Implementation Details
- **Persistence and deployment boundary**: Production file persistence is an
  exclusive local writer with transactional CAS, old-or-new crash recovery,
  fenced mempool fee-bump leases, and coordinated critical-task supervision.
  Active-active/shared filesystems and exactly-once fee-bump claims are not
  supported. Operators must follow
  [`docs/PERSISTENCE_TOPOLOGY.md`](docs/PERSISTENCE_TOPOLOGY.md).
- **TAM Engine**: The legacy growth/SYI simulation is disabled; no live TAM, liquidity, yield, tranche, or FX metric is published pending source qualification (#880).
- **WIF Manager**: Handles OIDC-to-GCP token exchange for enclave-signed attestations.
- **BitVM Verifier**: Implements state-root commitment verification for optimistic fraud proofs.
- **BitVM3 Adapter**: Research-only structural placeholder for garbled-circuit and recursive-proof verification; all paths fail closed pending a stable SDK, audit, and verified production deployment. Tracked in [#189](https://github.com/Conxian/conxian-gateway/issues/189).
- **ISO 20022 Forge**: Generates standardized XML banking messages for institutional egress.
- **ALEX Client**: Read-only/shadow interface for an unverified quote compatibility path plus a typed, fail-closed unsigned-intent/payload boundary. Exact network-qualified identifiers, nonzero `min_dy`, freshness, policy revisions, code hashes, admin state, price impact, and exposure caps are required by the core policy slice. No signer, broadcast, receipt, or reconciliation path is wired; see [`docs/research/ALEX_SETTLEMENT_EVIDENCE_AND_GATE_2026-07-22.md`](docs/research/ALEX_SETTLEMENT_EVIDENCE_AND_GATE_2026-07-22.md).
- **A2P Router**: Orchestrates global stateless OTP delivery via Infobip with HMAC verification.
- **NTT Relayer**: Observes and relays Native Token Transfer events for the sovereign bridge.

## 5. Audit & Alignment Progress (April 2026)
- **Mainnet Readiness Audit**: Completed audit of production execution and settlement paths. Verified mainnet-only guardrails for critical routes.
- **Compliance Hardening**: Verified TEE-based proposal enforcement and 144-block institutional timelock logic. Verified Multi-Currency Jurisdictional Sharding implementation boundaries.
- **Portfolio Mapping**: Created canonical portfolio map in `docs/PORTFOLIO_MAP.md`.
- **Readiness Gates**: Defined repository-scoped readiness criteria in `docs/READINESS_GATES.md`. Branch promotion policy (`dev` as integration, `main` as mainnet-only) enforced.
- **SAB Migration**: Mapped Web2 dependencies and sovereign target states in `docs/SAB_MIGRATION.md`.

- **R33 (ERP Sync)**: Replaced simulation with robust OData v4 field extraction logic supporting SAP/Oracle institutional standards, including x402 industrial intent and sector-specific metadata.
- **R38 (Phase 7 Verifications)**: Integrated 364-segment BitVM2 SNARK checkpoints and Global Jurisdictional Sharding logic to track fiat and token compliance rules.
