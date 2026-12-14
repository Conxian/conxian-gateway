-- Durable billing state for multi-replica gateways.
--
-- billing_rate_locks: the per-invoice rate lock written at subscribe, so a
-- rate move between subscribe and verify cannot invalidate a paid invoice. The
-- primary key is the invoice id; expiry is enforced by the caller.
--
-- billing_activations: the per-invoice idempotency guard. `INSERT ... ON
-- CONFLICT DO NOTHING` makes a replayed (or concurrently duplicated) verify
-- activate exactly once across replicas.

CREATE TABLE IF NOT EXISTS billing_rate_locks (
    invoice_id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL,
    monthly_sats BIGINT NOT NULL,
    term TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS billing_activations (
    invoice_id TEXT PRIMARY KEY,
    activated_at BIGINT NOT NULL
);
