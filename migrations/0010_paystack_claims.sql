-- Hosted card-checkout claim tokens.
--
-- The Paystack webhook mints a key server-to-server, so the browser never sees
-- it. A one-time, short-lived claim token lets the return page ask the gateway
-- to mint a fresh key after the gateway independently verifies the transaction
-- with Paystack. Only the token hash is stored; the token itself is returned to
-- the browser once at checkout.
--
-- Idempotent: CREATE TABLE IF NOT EXISTS converges on every startup.

CREATE TABLE IF NOT EXISTS paystack_claims (
    claim_token_hash TEXT        PRIMARY KEY,
    tenant_id        TEXT        NOT NULL,
    reference        TEXT        NOT NULL UNIQUE,
    status           TEXT        NOT NULL DEFAULT 'pending'
                     CHECK (status IN ('pending', 'claimed')),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at       TIMESTAMPTZ NOT NULL,
    claimed_at       TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_paystack_claims_tenant
    ON paystack_claims (tenant_id, created_at DESC);
