# Enabling the Lightning (crypto) rail

Status: **built, gated on an armed backend and a verified payment.** This is the sats-native
path: no card processor, no fiat anchor, no Merchant-of-Record.

The FIAT rail (Paystack) is deliberately left dark. It is held by third-party due diligence
and is not required here.

## Two rails, and arming one does not arm the other

This is the trap that costs days. The gateway has **two independent Lightning integrations**.

| Rail | Arms with | Code path | Unit |
|---|---|---|---|
| **L402 per-call** (canonical) | `NWC_URI` | `lib.rs` → `nwc_backend.rs` | 1,000 sats/call, sBTC |
| Subscription | `LIGHTNING_INVOICE_*` or `STRIKE_API_KEY` | `billing.rs` → `InvoiceBackendSelector` | sats/month |

`billing.rs` does **not** read `NWC_URI`. A deployment armed only with NWC can take L402
payments and cannot sell a subscription.

## 1. L402 — the fastest path, one variable

`internal/api/src/lib.rs` selects the settlement adapter from `NWC_URI` alone:

```bash
NWC_URI='nostr+walletconnect://<wallet-pubkey>?relay=<wss-relay>&secret=<secret>'
```

- Any NWC-capable wallet issues this. **No node, no bitcoind, no LNbits.**
- The wallet already holds channels, so inbound liquidity is the provider's problem, not
  yours. That is the whole reason this is the recommended path.
- Server-issues → client-pays → server-verifies (`make_invoice` / `lookup_invoice`). It never
  pays a client-supplied invoice, so arming NWC cannot open the #874 fund-drain path.
- Protected suffixes: `/settle`, `/ingress/iso20022`, `/ingress/pain001`, `/ingress/papss`,
  `/ingress/brics`, `/erp/sync`.
- Price: `L402_PER_CALL_SATOSHI = 1000`, asset `sBTC`.

An absent or malformed URI keeps the fail-closed backend and logs a warning. It never panics
and never silently disarms.

## 2. Pricing — sats-native is the default

The two plans that carry the revenue model are the only two with a USD target, and the USD
path fails closed without a rate:

| Plan | `amount_sats` | `usd_cents` | Without sats pricing |
|---|---:|---:|---|
| `starter` | 0 | none | 200 |
| `indie` | 37,700 | $29 | **503** |
| `business` | 128,000 | $99 | **503** |
| `enterprise` | 1,000,000 | none | 200 |

```bash
BILLING_PRICING_MODE=sats
```

Prices every plan at its own `amount_sats` and never consults a BTC/USD rate. Set this by
default on a sats-denominated deployment.

On a build that predates `BILLING_PRICING_MODE`, `BILLING_BTC_USD_REFERENCE=<usd per btc>`
makes the 503 disappear immediately, at the cost of a fiat anchor. That is a manual rate, not
a hedge — decide the refresh owner before relying on it.

## 3. Subscriptions — only if you need a monthly plan

`InvoiceBackendSelector::from_env()` picks the backend **once at startup**:

- `STRIKE_API_KEY` set → Strike. **Custodial; breaks the non-custodial claim.** Avoid.
- Otherwise → the lnbits-native HTTP backend:

```bash
LIGHTNING_INVOICE_CREATE_URL=<backend POST /api/v1/payments>
LIGHTNING_INVOICE_CHECK_URL=<backend GET  /api/v1/payments/{payment_hash}>
LIGHTNING_INVOICE_API_KEY=<invoice key, sent as X-Api-Key>
```

Amounts are read from `amount` in **millisatoshis** (divided by 1000), with `details/amount`
and sats-native `amount_sat` / `value` as fallbacks.

Also required for activation:

```bash
FUSION_JWT_SECRET=<signs the activation JWT>
PUBLIC_BASE_URL=<public base for callbacks>     # GATEWAY_PUBLIC_BASE_URL also read
```

## 4. Boot secrets

The gateway refuses to start without all three and names each missing one:

```bash
API_TOKEN=... OFFLINE_QUEUE_SECRET=... SETTLEMENT_INGRESS_SECRET=...
```

## 5. Verify

```bash
# pricing (expect 200 with the sats floor, not 503)
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"plan":"indie"}' https://api.conxian-labs.com/api/v1/billing/quote

# rail armed? (expect "nwc" with status ok)
curl -s https://api.conxian-labs.com/api/v1/agent/capabilities

# invoice (a real bolt11; "lnbc-sim-" means the simulated backend, i.e. not enabled)
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"plan":"indie"}' https://api.conxian-labs.com/api/v1/billing/subscribe
```

The platform-side go/no-go check is `scripts/verify_revenue_path.py --live`, which fails when
a paid plan does not quote.

## 6. Definition of done

The estate's own gate, in `platform/crypto-rail.evidence.json`:

> settlement is sellable only when a production preimage is verified

Not an env var, not a deployment, not a green health check. One real payment, and its
preimage recorded as evidence.

## 7. Known gaps

- **No NWC support in subscription billing.** `InvoiceBackendSelector` has no NWC variant, so
  an NWC-only deployment cannot sell a subscription. Closing it means reusing
  `nwc_backend::NwcLightningBackend` as one more backend variant.
- `POST /api/v1/billing/paystack/checkout` is mounted and validating but absent from
  `/openapi.json` (39 routes published, this one not among them). It belongs to the dark FIAT
  path.
