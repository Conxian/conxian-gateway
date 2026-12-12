-- One-time claim rows for Payfast hosted checkouts.
-- The ITN marks a row paid; the browser exchanges the claim token for a key.
CREATE TABLE IF NOT EXISTS payfast_claims (
    m_payment_id TEXT PRIMARY KEY,
    claim_token_hash TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    amount_minor BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    pf_payment_id TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    paid_at TIMESTAMPTZ,
    claimed_at TIMESTAMPTZ,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS payfast_claims_token_idx ON payfast_claims (claim_token_hash);
CREATE INDEX IF NOT EXISTS payfast_claims_status_idx ON payfast_claims (status);
