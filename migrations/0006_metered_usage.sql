-- Durable per-tenant metered-usage counters, bucketed by the same period
-- arithmetic as the rate card (BILLING_PERIOD_SECONDS).
--
-- One row per (tenant, period). The gateway is a single instance, so the
-- counters are incremented atomically here and the in-memory meter is a live
-- cache; the period-end invoice reads this table as the authoritative count.
--
-- Idempotent: CREATE TABLE IF NOT EXISTS converges on every startup.

CREATE TABLE IF NOT EXISTS metered_usage (
    tenant_id TEXT NOT NULL,
    period_start BIGINT NOT NULL,
    relay_messages BIGINT NOT NULL DEFAULT 0,
    rwa_verifications BIGINT NOT NULL DEFAULT 0,
    settlement_ops BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, period_start)
);
