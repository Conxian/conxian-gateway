-- Maps a gateway tenant back to the customer that pays its metered-usage
-- invoice. Populated from the Paystack `subscription.create` webhook
-- (`data.customer.customer_code` / `data.customer.email`).
--
-- Idempotent: CREATE TABLE IF NOT EXISTS converges on every startup.

CREATE TABLE IF NOT EXISTS tenant_customers (
    tenant_id TEXT PRIMARY KEY,
    customer_code TEXT,
    customer_email TEXT
);
