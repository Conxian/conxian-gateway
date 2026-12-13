# Metering arithmetic — machine-checked

An offline obligation about a pure function, and nothing more. These proofs say
what the rate card *must* compute for every input; they say nothing about
whether a charge was collected, whether a tenant exists, or whether the service
is running. Those are runtime claims and need a settled provider transaction.

The model mirrors `internal/api/src/metered_invoice.rs`, whose constants come
from `lib_conxian_core::billing::gateway` (ADR-009):

| Constant | Value |
| --- | --- |
| `RELAY_MESSAGE_COST_CENTS` | 1 |
| `RWA_VERIFICATION_COST_CENTS` | 5 |
| `SETTLEMENT_OP_COST_CENTS` | 10 |
| `ENTERPRISE_RELAY_THRESHOLD` | 100 000 |
| `ENTERPRISE_DISCOUNT_BPS` | 2 000 (20 %) |

## What is proved

| Theorem | Statement |
| --- | --- |
| `cost_below_threshold` | under the threshold the bill is exactly the rate card |
| `cost_above_threshold` | at or above it, the bill is the subtotal less one fifth |
| `cost_zero` | no usage, no charge |
| `discounted_le_subtotal` | the discount never exceeds the subtotal |
| `monotone_below` | within the undiscounted regime, more usage never costs less |
| `monotone_above` | within the discounted regime, more usage never costs less |
| `threshold_cliff` | **the threshold is a pricing cliff** — a tenant at 99 999 relay messages is billed more than one at 100 000, so message 100 000 has a negative marginal price |

`threshold_cliff` is the reason this file exists. The discount applies to the
whole subtotal, so crossing the threshold lowers the bill. It is proved here
rather than argued in a document, and the matching Rust test
(`internal/api/tests/metering_properties.rs`) pins the same behaviour, so a
pricing fix cannot land silently in one place and not the other. The decision is
gateway #1469.

## What is not modelled

The FX leg. `usd_cents_to_zar_cents` multiplies an `f64` rate and rounds; a
float conversion is not a suitable subject for this proof, and a model of the
integer *intent* would diverge from the code. It is covered by property tests
instead.

## Build

```bash
cd verification/lean && lake build
```

Toolchain: `leanprover/lean4:v4.36.0`, pinned in `lean-toolchain`. No Mathlib,
so the build takes seconds. `#print axioms` on each theorem reports no
`sorryAx`; `threshold_cliff` depends on no axioms at all.
