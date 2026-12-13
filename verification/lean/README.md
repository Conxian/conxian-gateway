# Metering arithmetic — machine-checked

An offline obligation about a pure function, and nothing more. These proofs say
what the rate card *must* compute for every input; they say nothing about
whether a charge was collected, whether a tenant exists, or whether the service
is running. Those are runtime claims and need a settled provider transaction.

The model mirrors `metered_cost_cents` in `internal/engine/src/billing.rs`,
whose constants come from `lib_conxian_core::billing::gateway` (ADR-009):

| Constant | Value |
| --- | --- |
| `RELAY_MESSAGE_COST_CENTS` | 1 |
| `RWA_VERIFICATION_COST_CENTS` | 5 |
| `SETTLEMENT_OP_COST_CENTS` | 10 |
| `ENTERPRISE_RELAY_THRESHOLD` | 100 000 |
| `ENTERPRISE_DISCOUNT_BPS` | 2 000 (20 %) |

## The shape: graduated, not volume

Two tier shapes are common in billing systems, and both are supported by
vendors such as Lago and Stripe:

- **Graduated** — each band's price applies only to the units inside that band.
- **Volume** — every unit is priced at the rate of the band the total reaches.

Volume pricing with a *descending* rate makes the bill fall when usage rises.
This repository had that shape: the 20 % discount applied to the whole metered
subtotal once relay reached 100 000, so 99 999 messages billed $999.99 and
100 000 billed $800.00 — a marginal price of −$199.99 for message 100 000
(gateway #1469). It is now graduated: the discount covers the relay messages
above the threshold, and nothing else.

## What is proved

| Theorem | Statement |
| --- | --- |
| `relay_cost_below` | below the threshold the relay line is exactly the rate card |
| `relay_cost_at_threshold` | at the threshold nothing is discounted |
| `relay_cost_le_gross` | the discount never exceeds the relay line |
| `relay_cost_monotone` | the relay line never falls as usage rises, at any volume |
| `cost_monotone_relay` | the whole bill never falls as relay usage rises |
| `cost_zero` | no usage, no charge |
| `no_cliff` | the bill at 100 000 is above the bill at 99 999 |
| `continuous_at_threshold` | crossing the threshold raises the bill by exactly one message |

`no_cliff` and `continuous_at_threshold` are the regression locks: they are the
statements the old shape falsified. `relay_cost_monotone` is stated without a
regime split, so a future threshold that reintroduces a discontinuity fails to
compile rather than shipping.

`#print axioms` reports no `sorryAx`. `no_cliff` and `continuous_at_threshold`
depend on no axioms at all; the monotonicity theorems depend only on `propext`
and `Quot.sound`.

## What is not modelled

The FX leg. `usd_cents_to_zar_cents` multiplies an `f64` rate and rounds; a
float conversion is not a suitable subject for this proof, and a model of the
integer *intent* would diverge from the code. It is covered by property tests
in `internal/api/tests/metering_properties.rs` instead.

## Build

```bash
cd verification/lean && lake build
```

Toolchain: `leanprover/lean4:v4.36.0`, pinned in `lean-toolchain`. No Mathlib,
so the build takes seconds.
