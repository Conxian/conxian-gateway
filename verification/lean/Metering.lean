/-
Metered-usage rate card (ADR-009), modeled after the Conxian gateway's
`internal/engine/src/billing.rs::metered_cost_cents`.

Scope: the integer arithmetic only — the USD-cent rate card and the enterprise
volume discount. The FX leg is `f64` in the implementation and is deliberately
not modeled here.

The shape is *graduated* pricing: the discount covers the relay messages above
the threshold, never the whole bill, so the bill cannot fall when usage rises.
The last theorem set states that, and `no_cliff` records the defect that the
earlier volume-tiered shape produced (gateway #1469).
-/

namespace Conxian.Metering

/-- Canonical rate card, mirroring `lib_conxian_core::billing::gateway`. -/
def relayCents : Nat := 1
def rwaCents : Nat := 5
def settlementCents : Nat := 10
def threshold : Nat := 100000
def discountBps : Nat := 2000

/-- Relay messages at list price up to the threshold, discounted above it. -/
def relayCost (relay : Nat) : Nat :=
  let above := relay - threshold
  relay * relayCents - above * relayCents * discountBps / 10000

/-- Metered cost in USD cents, base fee excluded. -/
def meteredCost (relay rwa settlement : Nat) : Nat :=
  relayCost relay + rwa * rwaCents + settlement * settlementCents

/-- The 2000 bps discount is one fifth of the marginal messages. -/
theorem discount_is_a_fifth (s : Nat) : s * discountBps / 10000 = s / 5 := by
  simp only [discountBps]
  omega

/-- Below the threshold the relay line is exactly the rate card. -/
theorem relay_cost_below {relay : Nat} (h : relay < threshold) :
    relayCost relay = relay * relayCents := by
  have hz : relay - threshold = 0 := by omega
  simp [relayCost, hz]

/-- At the threshold nothing is discounted, so the bill is continuous. -/
theorem relay_cost_at_threshold : relayCost threshold = threshold * relayCents := by
  simp [relayCost, threshold]

/-- The relay line never falls as usage rises. -/
theorem relay_cost_monotone {a b : Nat} (h : a ≤ b) : relayCost a ≤ relayCost b := by
  have hd : a * relayCents - (a - threshold) * relayCents * discountBps / 10000
      ≤ b * relayCents - (b - threshold) * relayCents * discountBps / 10000 := by
    simp only [relayCents, discountBps]
    omega
  simpa [relayCost] using hd

/-- The whole bill never falls as relay usage rises. -/
theorem cost_monotone_relay {a b rwa settlement : Nat} (h : a ≤ b) :
    meteredCost a rwa settlement ≤ meteredCost b rwa settlement := by
  simp only [meteredCost]
  have := relay_cost_monotone h
  omega

/-- The discount never exceeds the relay line. -/
theorem relay_cost_le_gross (relay : Nat) : relayCost relay ≤ relay * relayCents := by
  simp only [relayCost]
  exact Nat.sub_le _ _

/-- No usage, no charge. -/
theorem cost_zero : meteredCost 0 0 0 = 0 := by decide

/-- The bill at the threshold is above the bill one message below it: the cliff
    that the volume-tiered shape produced (99,999 → $999.99, 100,000 → $800.00)
    is gone. -/
theorem no_cliff :
    meteredCost (threshold - 1) 0 0 < meteredCost threshold 0 0 := by
  decide

/-- Crossing the threshold raises the bill by exactly one message. -/
theorem continuous_at_threshold :
    meteredCost threshold 0 0 - meteredCost (threshold - 1) 0 0 = relayCents := by
  decide

end Conxian.Metering
