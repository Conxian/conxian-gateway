-- One row per successfully initiated metered charge, keyed by (tenant, period).
--
-- The primary key makes charging idempotent at the database: a second attempt
-- for the same (tenant, period) is rejected. The deterministic Paystack
-- `reference` (see metered_invoice::metered_reference) additionally dedupes at
-- the provider, so a race between two gateways cannot double-charge.

CREATE TABLE IF NOT EXISTS metered_charges (
    tenant_id TEXT NOT NULL,
    period_start BIGINT NOT NULL,
    reference TEXT NOT NULL DEFAULT '',
    authorization_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'initiated',
    created_at BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, period_start)
);
