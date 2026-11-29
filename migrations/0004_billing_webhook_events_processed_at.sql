-- Converge billing_webhook_events.processed_at on databases whose table was
-- created before the column existed (or before it had a default). 0001 uses
-- CREATE TABLE IF NOT EXISTS, which is a no-op on an existing table, so the
-- column/default must be added explicitly here.
--
-- The backfill sets the migration instant, not the original processing time:
-- that is a documented approximation. The column is then made NOT NULL so
-- "row exists" and "row was applied" are the same claim in the data.

ALTER TABLE billing_webhook_events
    ADD COLUMN IF NOT EXISTS processed_at TIMESTAMPTZ;

UPDATE billing_webhook_events
    SET processed_at = now()
    WHERE processed_at IS NULL;

ALTER TABLE billing_webhook_events
    ALTER COLUMN processed_at SET DEFAULT now(),
    ALTER COLUMN processed_at SET NOT NULL;
