-- Dunning: track the per-period charge attempt so a failed charge can be
-- re-attempted with a fresh, deterministic Paystack reference.
--
-- `attempt` increments on each re-initiation; the reference is
-- `cxn_meter_<hash(tenant:period:attempt)>`. Without a per-attempt reference,
-- re-attempting a failed charge would reuse the same reference and be rejected
-- by Paystack as a duplicate transaction.

ALTER TABLE metered_charges ADD COLUMN IF NOT EXISTS attempt INTEGER NOT NULL DEFAULT 0;
