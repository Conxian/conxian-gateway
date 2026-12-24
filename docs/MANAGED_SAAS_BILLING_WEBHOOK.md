# Managed SaaS Gateway — Billing Webhook & Key Lifecycle

The Managed tier is provisioned automatically when the Merchant-of-Record
(Lemon Squeezy or Paddle) emits a subscription event. The webhook handler is
the only component that **mints and rotates** managed API keys; the Gateway
runtime never stores plaintext keys or LLM/agent payloads (BYOK / thin
orchestrator invariant).

## Implementation

`internal/api/src/mor_webhook.rs` (provider-neutral verification, event parsing,
and key lifecycle) + `internal/api/src/mor_webhook_store.rs` (`sqlx`/Postgres
key store and idempotency ledger). The route is mounted at
`POST /api/v1/billing/mor/webhook` only when `MOR_PROVIDER`, `MOR_WEBHOOK_SECRET`
and `MOR_WEBHOOK_DATABASE_URL` are all configured; otherwise it is not
advertised. Signature verification happens over the raw request body before any
entitlement mutation, and every failure path is a 4xx that changes no state.

## Flow

```
MoR (Lemon Squeezy / Paddle)
  └─ webhook (HMAC-signed over the raw body)
       └─ handler
            ├─ verify signature (fail closed) + timestamp window (Paddle)
            ├─ parse provider payload → normalized event
            ├─ record billing_webhook_events (idempotency; replay = no-op)
            ├─ subscription_created  → mint key   → INSERT managed_api_keys (hash)
            ├─ subscription_updated  → rotate key → retire active → INSERT new hash
            └─ subscription_cancelled/expired/payment_failed → revoke active key
```

The minted key plaintext is returned to the caller exactly once and never
logged; only `SHA-256(key)` is persisted.

## Provider signature schemes

| Provider | Header | Signed string | Encoding |
|----------|--------|---------------|----------|
| Paddle (recommended) | `Paddle-Signature` | `{ts}:{raw_body}` | HMAC-SHA256 hex |
| Paystack | `x-paystack-signature` | raw body | HMAC-**SHA512** hex, key = the API secret key |
| Lemon Squeezy (retired 2027-03-31) | `X-Signature` | raw body | HMAC-SHA256 hex |

Paddle is the recommended provider (selected 2026-11-11) because its catalogue is
API-first — products and prices are created over the API, so the store is
scriptable and sandbox-reproducible, unlike Lemon Squeezy's dashboard-only
catalogue (`POST /v1/products` → 405). See `conxian-business`
`docs/research/MOR_PROVIDER_API_FIRST_REPLACEMENT_2026_11_11.md`. Both schemes are
implemented; switching is `MOR_PROVIDER=paddle` plus the destination signing
secret.

Paddle's `ts` is checked against a 5-second replay tolerance (its documented
default); multiple `h1` values are accepted so secret rotation does not drop
deliveries. Lemon Squeezy signs the raw body alone and documents no unique event
id, so its idempotency key is derived from `meta.event_name` + `data.id`.

## Neon schema

`migrations/0001_managed_api_keys.sql` — `managed_api_keys` (key hashes, never
plaintext) + `billing_webhook_events` (idempotency ledger).
`migrations/0005_managed_api_keys_superseded_status.sql` — renames the retired
status from `rotating` to `superseded` (see below). Target project:
**Gateway** (`neon-project-<redacted>`). The tenant column is not globally unique;
a partial unique index enforces at most one `active` key per tenant so the
rotate flow works.

## Key minting / rotation rules

1. **Mint** — on `subscription_created`: generate `cxn_agent_<32-hex>`, store
   only `SHA-256(key)` in `api_key_hash`, mark `active`.
2. **Rotate** — on `subscription_updated` / manual `rotate`: retire the current
   row (`superseded`), insert a new `active` row. The gateway resolves the new key
   by hash from the durable store on the next request (no env reload needed).
3. **Revoke** — on `cancelled`/`expired`/`payment_failed`: set `revoked`.
4. **Idempotency** — key the webhook on the MoR event `id`; a replay of an
   already-processed event is a no-op (enforced by the `billing_webhook_events`
   primary key). The event is recorded before provisioning so a crash cannot
   double-grant on retry.

## Key status semantics

`managed_api_keys.status` is `active`, `revoked` or `superseded`:

- `active` — the single key a tenant may present; enforced by the partial unique
  index. The auth path (`active_key` / `active_key_by_hash`) accepts **only**
  this status.
- `superseded` — the previous key after a rotate. It stops authenticating the
  instant the new `active` row is inserted: there is **no grace window**, and the
  name is chosen to say so (`rotating` previously implied one).
- `revoked` — the key after cancellation/expiry/payment failure.

## Ledger retention

`billing_webhook_events` doubles as the replay guard, so rows must outlive the
provider's retry window before any pruning could be considered. Measured retry
windows (2026-11-29):

| Provider | Retry behaviour | Source |
|----------|-----------------|--------|
| Paddle (recommended) | live: up to 60 attempts over ~2 days (`60 × n^1.1` s backoff); sandbox: 3 attempts within ~2 min | `developer.paddle.com/webhooks/about/respond-to-webhooks/#handle-retries` |
| Lemon Squeezy (legacy, EOL 2027-03-31) | up to 3 further attempts, exponential backoff (≈5 s / 25 s / 125 s), then dropped | `docs.lemonsqueezy.com/help/webhooks/webhook-requests` |

Retention decision: keep events for **at least 30 days** (≥ 15× the longest
documented retry window). No pruning is implemented today — each row is a few
tens of bytes, so growth is negligible at the current one-row-per-event volume.
Pruning, if ever added, must not delete rows newer than the 30-day floor.

## Known gap: minted-key delivery to the buyer

The webhook handler returns the minted key plaintext in the HTTP response body
to the MoR (`{"status":"minted","api_key":"cxn_agent_…"}`). The caller is the
signature-verified provider, **not** the subscriber, and neither provider
forwards that body to the buyer. Delivering the key to a paying customer —
email, a provider-hosted license-key field, or a subscriber-facing fetch
endpoint authenticated by the checkout session — is an open product decision
(Business #2147), not a code defect in the mint path.

## Gateway binding

The gateway process consumes `MANAGED_API_KEYS` (JSON `{"<api_key>":"<tenant>"}`)
and `FUSION_JWT_SECRET`. On startup `TenantKeyRegistry::from_env` loads these
into the in-memory registry; per-tenant rate limiting and Sentinel secret
filtering are enforced in `internal/api/src/tenant.rs`. The managed subscriber
surface is `https://api.conxian-labs.com/v1/agent/*`.

When `MOR_WEBHOOK_DATABASE_URL` is set, the managed-auth path also resolves a
presented `cxn_agent_*` bearer by its SHA-256 hash against the same durable store
the webhook writes to (`KeyStore::active_key_by_hash`). This means a key minted
by a webhook authenticates immediately, without mirroring the plaintext into
`MANAGED_API_KEYS` or restarting the process. `MANAGED_API_KEYS` remains the
fallback for keys provisioned out of band. A store lookup error denies the
request (fail closed).

## Environment

| Variable | Purpose |
|----------|---------|
| `MERCHANT_CHECKOUT_URL` | MoR checkout URL (credit-card path) |
| `MOR_PROVIDER` | `paystack`, `paddle` or `lemonsqueezy`; enables the webhook route |
| `MOR_WEBHOOK_SECRET` | MoR webhook signing secret (per destination) |
| `DATABASE_URL` | Durable Neon/Postgres URL. The legacy name `MOR_WEBHOOK_DATABASE_URL` still works and logs a warning. |
| `MANAGED_API_KEYS` | JSON map of live managed keys (from Neon) |
| `FUSION_JWT_SECRET` | HS256 secret for short-lived Fusion tokens |
| `PAYSTACK_CHECKOUT_ENABLED` | Opt-in card checkout (`1`/`true`/`yes`/`on`); default off until settlement is qualified |
| `RATE_LIMIT_REQUESTS_PER_MINUTE` | Per-tenant request budget (default 120) |

> The webhook requires MoR credentials (webhook signing secret + Neon write
> role). These are operator-managed and intentionally out of scope for CI. The
> `mor-webhook-conformance` workflow verifies the store against a disposable
> `postgres:19` service container using `MOR_WEBHOOK_TEST_DATABASE_URL`; no
> production credential or live payment is involved. A real payer journey
> (payment → entitlement → metering → support) remains a separate acceptance
> gate under Business #1343 / #1591.

## Paystack (selected 2026-11-30)

Lemon Squeezy stops processing on **2027-03-31** and Stripe Managed Payments does
not confirm South Africa, so the card rail moves to Paystack (`MOR_PROVIDER=paystack`).

- **Signature**: `x-paystack-signature` = HMAC-SHA512 of the raw body, keyed with the
  account **secret key** (`sk_live_…`). There is no separate webhook secret, so
  `MOR_WEBHOOK_SECRET` must hold that same secret key. Rotating the key rotates the
  signature key — rotate both together.
- **Tenant**: `data.metadata.tenant_id`. Set it when initialising the transaction;
  an event without it is rejected (400) rather than guessed.
- **Events acted on**: `subscription.create` → mint. `subscription.disable` and
  `invoice.payment_failed` → revoke.
- **Events acknowledged but not acted on** (`{"status":"ignored"}`, HTTP 200):
  `charge.success` fires on every renewal and `subscription.not_renew` still has
  paid time left, so neither may rotate or revoke a key the tenant paid for.
  Answering 4xx would make Paystack retry an event we deliberately skip.
- **Idempotency**: `ps:{event}:{data.id}`, because `data.id` is unique per object
  rather than per event.

### Starting a checkout

`POST /api/v1/billing/paystack/checkout` with
`{"tenant_id": "...", "email": "...", "callback_url": "https://www.conxian-labs.com/console/card-return/"}`
returns a Paystack hosted-checkout URL (`authorization_url`, `reference`, `mode`) and a one-time
`claim_token`. The tenant is stamped into `metadata.tenant_id`, which is the only field the webhook
trusts. `callback_url` is optional but, when present, must have an origin in
`PAYSTACK_ALLOWED_CALLBACK_ORIGINS` (comma-separated; default
`https://www.conxian-labs.com`). This is the open-redirect boundary for the hosted payment.

The endpoint is **closed by default**. A configured Paystack key and price are not enough: the
operator must also set `PAYSTACK_CHECKOUT_ENABLED` to a truthy value. Settlement is still a
qualification gate (Business #2299), and a direct API caller must not be able to buy a product
that cannot settle while the site correctly refuses to sell it.

Two rules, both deliberate:

- **The price is never taken from the request.** It comes from `PAYSTACK_PLAN_CODE` (a subscription,
  where Paystack prices the plan) or `PAYSTACK_AMOUNT_MINOR` (a one-off, in cents). A caller that
  could name its own price could buy a business subscription for one rand.
- **Nothing is enabled implicitly.** With neither configured the endpoint answers **503**, so an
  unconfigured gateway cannot start a checkout it cannot price.

`mode` tells the caller which path will grant the key:

| Mode | Configured by | Granted by |
|---|---|---|
| `subscription` | `PAYSTACK_PLAN_CODE` | `subscription.create` |
| `oneoff` | `PAYSTACK_AMOUNT_MINOR` + `metadata.grant=oneoff` | `charge.success` with **no** `data.plan` |

A subscription renewal also fires `charge.success`, but it carries `data.plan`, so it is acknowledged
and ignored — renewals must never supersede a key the tenant already paid for.

### Claiming a hosted-card key

A webhook-minted key is delivered server-to-server, so the browser cannot see it. The checkout
therefore also returns a `claim_token` (64 hex characters). The browser store it in session storage
and posts it back after Paystack redirects:

```
POST /api/v1/billing/paystack/claim
{"claim_token": "<from checkout>", "reference": "<from the return URL>"}
```

The gateway:

1. looks up the SHA-256 hash of the token and its unexpired, unused claim row;
2. calls Paystack `GET /transaction/verify/{reference}` with the secret key;
3. requires `data.status == "success"`, `metadata.tenant_id` equal to the claim tenant, and the
   configured plan code or a sufficient amount;
4. consumes the claim atomically and mints one managed key;
5. returns `{tenant_id, api_key, endpoint_url, tier}` once. The key is not stored.

The row lives in `paystack_claims` (migration `0010`). It expires after 30 minutes. A failed mint
re-opens the claim so a transient error does not burn the customer's only retrieval path. If the
Paystack webhook reaches the gateway first, it mints a key; when the browser later claims, the
claim mints a second key, and the webhook's later retry is a no-op because
`PgKeyStore::apply_event_atomic` never supersedes an active key for a `Mint` action. Whichever path
finishes first leaves a key the customer can actually use.
