# BitVM3 Adapter — Gap Analysis & Implementation Roadmap

> **Session 57+ | 2026-08-06**
>
> Tracks the BitVM3 adapter gap identified in [Gateway issue #189](https://github.com/Conxian/conxian-gateway/issues/189) and addressed structurally in [PR #322](https://github.com/Conxian/conxian-gateway/pull/322).

## Current State

| Component | Status | Evidence |
|-----------|--------|----------|
| **BitVM3 Adapter** | ✅ Research placeholder (registry-wired, fail-closed) | `internal/engine/src/bitcoin/bitvm3_adapter.rs` — fail-closed, 4 contract tests; registered as `bitvm3` in the Gateway `multi_chain` registry |
| **BitVM Adapter (Groth16)** | 🟡 Boundary | `bitvm_adapter.rs` — BN254 envelope, backend-neutral; MockGroth16Verifier only |
| **BitVM2 Adapter** | 🟡 Boundary | Top-level `bitvm_adapter.rs` — role/encoding/instance validation; SDK path fixed (PR #322) |
| **BitVMX-CPU Eval** | 🔬 Research | `tools/bitvmx-eval/` — isolated subprocess evaluator; not in production dep graph |
| **Groth16 Production Backend** | ❌ Not wired | `groth16_verifier.rs` — contract defined; no pairing library, no production verifier |
| **RISC Zero Verifier** | 🟡 Unwired | `risc0_verifier.rs` — adapter exists; no runtime integration |

> **Correction — 2026-12-25.** Two things in this document were stale. The
> cross-repository gate table below listed [Nexus #169](https://github.com/Conxian/conxian-nexus/issues/169)
> and [Platform #1187](https://github.com/Conxian/conxius-platform/issues/1187) as
> open; both are now closed. The "no public release exists" statement for the
> external-dependency section is also false as of 2026-11-20. The gate table is
> replaced with the L0–L5 readiness ladder, which is the acceptance-test scale
> Nexus and Gateway now share. Source of record:
> [`conxian-nexus/docs/research/BITVM_ORG_RESEARCH_AND_ROADMAP_2026_12_25.md`](https://github.com/Conxian/conxian-nexus/blob/dev/docs/research/BITVM_ORG_RESEARCH_AND_ROADMAP_2026_12_25.md).

## What's Missing for BitVM3 Production Readiness

The structural placeholder is in place. Before any production wiring:

### 1. External Dependencies (blocked)

- **Stable BitVM3/GC SDK**: ~~No public release, API, or audited implementation exists~~ **Corrected 2026-12-25:** `GOATNetwork/bitvm2-node` v0.4.0 (Apache-2.0) was released 2026-11-20 and runs GOAT's BitVM3 testnet. It is a released node-level implementation, not an audited one: there is no third-party audit report and no independent reproduction. IACR ePrint 2026/933 remains paper/protocol only.
- **BitVMX-GC**: ~~Targeting 2026; no stable public revision (closed source as of Feb 2026)~~ **Corrected 2026-12-25:** `GOATNetwork/bitvm2-gc` publishes Groth16 and DV-SNARK garbled verifiers (10,398,026,901 gates for the Groth16 circuit). It has **no root `LICENSE` file**, no release tag, and no independent reproduction, so it remains licence- and evidence-blocked.
- **Garbled circuit verifier**: `BitVM/garbled-snark-verifier` ships three runnable cut-and-choose protocols, including the VSSS + adaptor-signature variant the BitVM3 paper uses, under **GPL-3.0-only**. Open soundness-relevant issues remain (subgroup checks, gate-hash suitability, on-chain commitment validation).

### 2. Gateway-Internals

Already landed (no SDK required):
- ✅ `BitVm3Adapter` re-exported from `conxian_engine` (`internal/engine/src/lib.rs`)
- ✅ `bitvm3` variant registered in the `multi_chain` registry in `main.rs`, so
  `/api/v1/chains/bitvm3/*` is acknowledged and fails closed (HTTP `501`,
  `code: verifier_unavailable`, `authoritative: false`)
- ✅ API-level regression tests cover verify / prepare / height for the lane

Remaining (when a stable garbled-circuit SDK ships):
- Define BitVM3-specific Groth16/GC envelope schema (extends or parallels existing BN254 envelope)
- Add positive/negative test vectors for garbled-circuit verification
- Add HTTP route with fail-closed semantics (follows PR #278 pattern)

### 3. Cross-Repository Gates — the L0–L5 ladder

The old gate table (Platform #1187, Nexus #169, Enclave #202) is retired:
Platform #1187 and Nexus #169 are closed. Gating now follows the ladder, where
each level needs an acceptance test that fails CI when the claim stops holding.

| Level | Claim | Status 2026-12-25 | Acceptance test lives in |
|-------|-------|-------------------|--------------------------|
| **L0** | No false positives | Nexus: met. Gateway: met (typed fail-closed errors, PR #278). | Nexus `bitvm3.rs` unit tests; Gateway `bitvm3` lane regression tests |
| **L1** | A proof verifies against a real circuit | Nexus: met (`MmrStateTransitionCircuit`, gated e2e). | `conxian-nexus/tests/state_transition_circuit_test.rs`, `state_transition_groth16_e2e.rs` |
| **L2** | Two implementations agree byte-for-byte | **Nexus + Gateway: met by this change.** Enclave: open. | `internal/engine/tests/nexus_state_transition_vector.rs` (this repo), `conxian-nexus/tests/groth16_conformance_vector_test.rs` |
| **L3** | The anchored context is real | Recorded anchor fixture only. Public inputs 4..=9 are declared but unconstrained. | `conxian-nexus/tests/bitcoin_anchor_binding_test.rs` |
| **L4** | A dispute can be executed | Partial: Nexus exposes the hashlock verifier (`POST /v1/verify/bitvm3/disprove`); no `Assert`/`Disprove` builder exists. | Gateway (not built) |
| **L5** | A bridge state is observable end to end | Not met; needs L4 first. | Gateway (not built) |

Gateway's remaining work is L4/L5, not L1/L2: an `Assert`/`Disprove` builder, an
`(assert_txid, hashlock)` publisher into Nexus's trust-anchor registry, a graph
state machine with the challenge window as an observable field, and operator bond
accounting. Enclave must move from BLS12-381 to BN254 before its verdicts compose.


### 4. Promotion Gates (do not proceed until all satisfied)
- [ ] Stable maintained API/release + reconciled license
- [x] Explicit curve, circuit, VK registry, public-input, and root/state-transition contract — **Nexus** publishes the BN254 `nexus-state-transition-v1` profile with a real MMR circuit; Gateway's schema-v1 envelope and statement encoding reproduce its statement hash. A VK is still valid for one `(prev_size, batch)` shape and the envelope does not yet name the shape.
- [x] Positive and negative vectors (mutated proof/input/root, malformed envelope cases) — `vectors/groth16-state-transition-v1.json`, pinned and consumed by `internal/engine/tests/nexus_state_transition_vector.rs`.
- [ ] Pairing, curve-point, and subgroup validation
- [ ] Complete SPV/dispute/disablement semantics
- [ ] Reproducible resource measurements on approved hardware
- [ ] Independent security review and verified deployment evidence
- [ ] Explicit ownership for cryptographic verification, evidence normalization, enclave attestation, policy enforcement, and client presentation

## Next Steps (when unblocked)

1. ~~Pin a specific BitVM3/GC SDK revision with reconciled license~~ — `bitvm2-node` v0.4.0 is available to test against, but only as a harness (roadmap Phase 6); the licence is reconciled (Apache-2.0) and the audit is not.
2. Build the BitVM3-core `Assert`/`Disprove` builder and publish `(assert_txid, hashlock)` into Nexus's trust-anchor registry (roadmap Phase 5.1–5.2). This is Gateway's work, not Nexus's.
3. Adopt a shape-qualified circuit id (`circuit_id_for_shape`) in the envelope so more than one MMR shape can be registered at a time.
4. Implement `verify_state_proof` with actual garbled-circuit verification
5. Add HTTP route behind feature gate
6. Run resource benchmarks (wall time, peak RSS, proof size)
7. ~~Cross-reference with Platform #1187, Nexus #169, Enclave #202~~ — Platform #1187 and Nexus #169 are closed. The remaining cross-repo dependency is [Enclave #202](https://github.com/Conxian/conxius-enclave-sdk/issues/202) (BN254 migration + release acceptance).

## Monitoring Triggers

Re-open implementation scoping when:
- A public BitVM3 or BitVMX-GC SDK ships with a stable release/API **and** an audit report
- Independent positive/negative test vectors are reproducible across all three consuming repositories
- License is reconciled and approved
- Cross-repo gates (Enclave BN254 migration, Enclave #202) are resolved

Until then: keep `BitVm3Adapter` as research-only, fail-closed, and tracked in #189.

---

*Generated during Session 57+ (2026-08-06) as part of the A+B expansion phase.*
