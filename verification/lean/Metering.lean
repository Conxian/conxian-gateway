/-
Metered-usage rate card (ADR-009), modeled after the Conxian gateway's
`internal/api/src/metered_invoice.rs`.

Scope: the integer arithmetic only — the USD-cent rate card and the enterprise
volume discount. The FX leg is `f64` in the implementation and is deliberately
not modeled here.

The last theorem is the reason this file exists: the discount applies to the
whole subtotal at the threshold, so the marginal message is priced negative.
-/

namespace Conxian.Metering

/-- Canonical rate card, mirroring `lib_conxian_core::billing::gateway`. -/
def relayCents : Nat := 1
def rwaCents : Nat := 5
def settlementCents : Nat := 10
def threshold : Nat := 100000

/-- Metered subtotal in USD cents, base fee excluded. -/
def subtotal (relay rwa settlement : Nat) : Nat :=
  relay * relayCents + rwa * rwaCents + settlement * settlementCents

/-- Subtotal after the enterprise volume discount, applied to the whole subtotal. -/
def meteredCost (relay rwa settlement : Nat) : Nat :=
  let s := subtotal relay rwa settlement
  if relay ≥ threshold then s - s * 2000 / 10000 else s

/-- The 2000 bps discount is exactly one fifth of the subtotal. -/
theorem discount_is_a_fifth (s : Nat) : s * 2000 / 10000 = s / 5 := by omega

/-- Below the threshold the bill is exactly the rate card. -/
theorem cost_below_threshold {relay rwa settlement : Nat} (h : relay < threshold) :
    meteredCost relay rwa settlement = subtotal relay rwa settlement := by
  simp [meteredCost, Nat.not_le.mpr h]

/-- At or above the threshold the bill is the subtotal less a fifth. -/
theorem cost_above_threshold {relay rwa settlement : Nat} (h : threshold ≤ relay) :
    meteredCost relay rwa settlement
      = subtotal relay rwa settlement - subtotal relay rwa settlement / 5 := by
  simp [meteredCost, h, discount_is_a_fifth]

/-- No usage, no charge. -/
theorem cost_zero : meteredCost 0 0 0 = 0 := by decide

/-- The discount can never exceed the subtotal. -/
theorem discounted_le_subtotal (relay rwa settlement : Nat) :
    meteredCost relay rwa settlement ≤ subtotal relay rwa settlement := by
  unfold meteredCost
  split
  · exact Nat.sub_le _ _
  · exact Nat.le_refl _

/-- Within the undiscounted regime, more usage never costs less. -/
theorem monotone_below {a b : Nat} (h : a ≤ b) (hb : b < threshold)
    (rwa settlement : Nat) :
    meteredCost a rwa settlement ≤ meteredCost b rwa settlement := by
  have ha : a < threshold := by omega
  rw [cost_below_threshold ha, cost_below_threshold hb]
  simp only [subtotal, relayCents, rwaCents, settlementCents]
  omega

/-- Within the discounted regime, more usage never costs less. -/
theorem monotone_above {a b : Nat} (h : a ≤ b) (ha : threshold ≤ a)
    (rwa settlement : Nat) :
    meteredCost a rwa settlement ≤ meteredCost b rwa settlement := by
  have hb : threshold ≤ b := by omega
  rw [cost_above_threshold ha, cost_above_threshold hb]
  simp only [subtotal, relayCents, rwaCents, settlementCents]
  omega

/-- The threshold is a pricing cliff: the tenant one message below it is billed
    more than the tenant at it, so message number `threshold` has a negative
    marginal price. -/
theorem threshold_cliff : meteredCost 99999 0 0 > meteredCost 100000 0 0 := by
  decide

end Conxian.Metering
