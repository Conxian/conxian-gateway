# Payfast sandbox integration

Status: implemented, opt-in, sandbox-first.
Date: 2026-12-12

The gateway exposes a Payfast one-off checkout next to the Paystack rail. The
flow reuses the one-time claim model: checkout creates a claim, the ITN marks it
paid, and the browser exchanges the claim token for a managed key.

## Routes

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/api/v1/billing/payfast/checkout` | Create a signed Payfast form |
| `POST` | `/api/v1/billing/payfast/itn` | Receive and verify the ITN |
| `POST` | `/api/v1/billing/payfast/claim` | Exchange a paid claim for a key |

## Configuration

| Variable | Required | Meaning |
|---|---|---|
| `PAYFAST_MERCHANT_ID` | yes | Payfast merchant id |
| `PAYFAST_MERCHANT_KEY` | yes | Payfast merchant key |
| `PAYFAST_PASSPHRASE` | no | Salt appended to every signature |
| `PAYFAST_AMOUNT_MINOR` | yes | Server-side price in cents (ZAR) |
| `PAYFAST_ITEM_NAME` | no | Checkout label; default `Conxian managed gateway` |
| `PAYFAST_SANDBOX` | no | Default `true`; set `false` for live |
| `PAYFAST_BASE_URL` | no | Override the process host |
| `PAYFAST_VALIDATE_URL` | no | Override `/eng/query/validate` (tests) |
| `PAYFAST_RETURN_URL` | no | Browser return URL; default `https://www.conxian-labs.com/billing/complete` |
| `PAYFAST_CANCEL_URL` | no | Browser cancel URL; defaults to the return URL |
| `PAYFAST_NOTIFY_URL` | no | ITN URL; defaults to `PUBLIC_BASE_URL/api/v1/billing/payfast/itn` |
| `PAYFAST_ALLOWED_CALLBACK_ORIGINS` | no | Comma-separated return origins |
| `PAYFAST_CHECKOUT_ENABLED` | yes | `1`/`true`/`yes`/`on` to take money |

The checkout route returns `503` when the merchant id/key/amount are missing or
the enable flag is off. The ITN route returns `503` without the same config and
the durable claim store.

## Deploying from GitHub

`.github/workflows/deploy-do.yml` writes the Payfast block when these repository
secrets exist:

| Secret | Meaning |
|---|---|
| `PAYFAST_MERCHANT_ID` | Merchant id; the step is skipped when this is unset |
| `PAYFAST_MERCHANT_KEY` | Merchant key |
| `PAYFAST_PASSPHRASE` | Salt passphrase |
| `PAYFAST_AMOUNT_MINOR` | Positive integer, ZAR cents |
| `PAYFAST_SANDBOX` | `true` for sandbox, `false` for live; defaults to `false` |

The step replaces every existing `PAYFAST_*` line in `/etc/conxian-gateway.env`,
writes the return/notify URLs and `PAYFAST_CHECKOUT_ENABLED=1`, then the normal
preflight and restart run. Set the repository variable `PAYFAST_DEPLOY=true`
after adding the secrets; the step is skipped while the variable is unset
(`secrets` cannot be used in an `if` expression). The values are copied in a
0600 temp file, not on the SSH command line. Add the secrets and the variable,
run `Deploy Gateway (DigitalOcean)`, and the route moves from `503` to `200` for
a valid checkout. Use sandbox credentials only on a non-production host: a
sandbox payment must never mint a production key.

## Signature rules

Checkout fields are signed in the documented order: the merchant identifiers,
return/cancel/notify URLs, names, email, payment id, amount, item, custom
fields, confirmation. ITN fields are signed in the **exact order received**,
stopping at `signature`.

- Skip blank values.
- URL-encode with uppercase percent escapes; spaces become `+`.
- Append `&passphrase=<encoded>` when a passphrase is configured.
- MD5 the resulting string as lowercase hex.

## Flow

1. `POST /billing/payfast/checkout` with `{ tenant_id, email, name_first?, name_last?, callback_url? }`.
2. The gateway stores a claim (`m_payment_id`, hashed claim token, tenant, amount, 24 h expiry) and returns `action_url`, ordered `fields`, `m_payment_id`, and `claim_token`.
3. The client builds a form POST to `action_url` with the returned fields.
4. Payfast posts the ITN to `/billing/payfast/itn`. The gateway verifies the signature, merchant id, `payment_status=COMPLETE`, and amount; confirms server-to-server at `/eng/query/validate` and requires `VALID`; then marks the claim paid (idempotent on `pf_payment_id`).
5. The return page calls `POST /billing/payfast/claim` with `{ claim_token, m_payment_id }` and receives the managed key once.

## Wallet methods

Payfast's hosted payment page supports Apple Pay and Google Pay alongside cards,
Instant EFT, QR, and other methods. No gateway code change is required: enable the
wallets in the Payfast dashboard for the merchant account, and the hosted form shows
them when the customer's device supports them. Payfast lists Apple Pay and Google Pay
at 3.2% + R2.00 per transaction (2026-12-12). This is the fastest wallet path while
the Paystack account is pending.

## Sandbox test

1. Create sandbox merchant credentials in the Payfast sandbox dashboard and set a passphrase.
2. Expose the gateway with a tunnel so Payfast can reach `/api/v1/billing/payfast/itn`.
3. Set the variables above and `PAYFAST_CHECKOUT_ENABLED=1`.
4. Start a checkout and pay with the sandbox test card.
5. Confirm the ITN returns `200`, the claim becomes `paid`, and the claim call returns a key exactly once.

Unit tests cover signature ordering, blank exclusion, passphrase handling,
encoding, amount parsing, ITN tamper rejection, and the exact `VALID`
confirmation body. Run `cargo test -p conxian_api payfast`.

## Security notes

- The amount is always server-side; the request cannot name a price.
- The ITN is never trusted on signature alone: the server-to-server confirmation is mandatory.
- `pf_payment_id` is the idempotency key; a different payment id for a paid claim is a conflict.
- The claim token is stored only as a SHA-256 hash and is consumed once.
- Payfast supports optional source-IP checks; add them at the edge or in a follow-up if the deployment needs them.
- Do not log ITN bodies or claim tokens.

## Production checklist

- [ ] Live merchant id/key and passphrase in the vault.
- [ ] `PAYFAST_SANDBOX=false`.
- [ ] Public HTTPS `notify_url` reachable by Payfast.
- [ ] `PAYFAST_CHECKOUT_ENABLED=1` only after a sandbox purchase and a claim round-trip.
- [ ] Monitor ITN `4xx`/`5xx` rates and claim conflicts.
