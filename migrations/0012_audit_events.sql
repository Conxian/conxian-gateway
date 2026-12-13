-- Shared, append-only audit trail for security-relevant gateway events (#1396).
-- The request path only INSERTs; the gateway's PostgresAuditSink prunes rows
-- older than the configured retention window.
CREATE TABLE IF NOT EXISTS gateway_audit_events (
    id BIGSERIAL PRIMARY KEY,
    kind TEXT NOT NULL,
    subject TEXT NOT NULL,
    detail TEXT NOT NULL,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS gateway_audit_events_recorded_at_idx
    ON gateway_audit_events (recorded_at);
