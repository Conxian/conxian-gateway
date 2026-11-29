-- Rename the misleading 'rotating' status to 'superseded'.
--
-- Rotation retires the previous key immediately: the auth lookup only accepts
-- `status = 'active'`, so the instant a new key is minted the old one stops
-- authenticating. 'rotating' implied a grace window that does not exist, and
-- an operator reading `status = 'rotating'` at 2am would reasonably assume the
-- old key still works. 'superseded' states what is true: the row has been
-- replaced and no longer authenticates.
--
-- 0001 uses `CREATE TABLE IF NOT EXISTS`, which is a no-op on a database whose
-- table was created with the old CHECK, so the rename is applied explicitly
-- here. The old CHECK must be dropped before the UPDATE: it lists 'rotating'
-- and rejects 'superseded', so the rows cannot be rewritten until it is gone.
-- Idempotent: DROP IF EXISTS + ADD converge the constraint on every startup,
-- and the UPDATE is a no-op once no 'rotating' rows remain.

ALTER TABLE managed_api_keys
    DROP CONSTRAINT IF EXISTS managed_api_keys_status_check;

UPDATE managed_api_keys
    SET status = 'superseded'
    WHERE status = 'rotating';

ALTER TABLE managed_api_keys
    ADD CONSTRAINT managed_api_keys_status_check
    CHECK (status IN ('active', 'revoked', 'superseded'));
