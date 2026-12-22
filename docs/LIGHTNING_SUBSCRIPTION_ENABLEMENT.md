# Enabling the Lightning (crypto) subscription rail

Status: **built, gated on a live invoice backend and inbound liquidity.** This is the
sats-native path: no card processor, no fiat anchor, no Merchant-of-Record.

The FIAT rail (Paystack) is deliberately left dark. It is held by third-party due
diligence and is not required for this path.

## The path as built

`internal/api/src/billing.rs` (Gateway #507):

```
POST /api/v1/billing/quote      -> price a plan (no side effects)
POST /api/v1/billing/subscribe  -> create a Lightning invoice (bolt11), fail-closed
POST /api/v1/billing/verify     -> check settlement, mint cxn_agent_ key + Fusion JWT
GET  /api/v1/billing/balance    -> metered credit balance (managed auth)
```

Verification is checked against an operator-owned invoice-check URL. Without a real
backend, verification **rejects** — it never trusts an invoice id alone.

## 1. Price in sats, not in fiat

Set:

```
BILLING_PRICING_MODE=sats
```

This prices every plan at its own `amount_sats` and never consults a BTC/USD rate.
Without it, the two plans that carry the revenue model return **503**, because they
are the only two with a USD target and the USD path fails closed when no reference
is configured:

| Plan | `amount_sats` | `usd_cents` | Without `sats` mode |
|---|---:|---:|---|
| `starter` | 0 | none | 200 |
| `indie` | 37,700 | $29 | **503** |
| `business` | 128,000 | $99 | **503** |
| `pro` (legacy alias) | 100,000 | $99 | **503** |
| `enterprise` | 1,000,000 | none | 200 |

If you ever *do* want fiat-anchored pricing, set `BILLING_BTC_USD_REFERENCE`
(USD per BTC) instead and leave `BILLING_PRICING_MODE` unset. That is a manual rate,
not a hedge — decide the refresh cadence and owner first.

## 2. Point it at an invoice backend

`InvoiceBackendSelector::from_env()` picks the backend **once at startup**:

- If `STRIKE_API_KEY` is set → Strike. **Do not use this.** Strike is a custodial
  processor; it breaks the non-custodial claim and the operator-owned-invoice-URL
  invariant the fail-closed check enforces.
- Otherwise → the lnbits-native HTTP backend:

```
LIGHTNING_INVOICE_CREATE_URL=<lnbits POST /api/v1/payments>
LIGHTNING_INVOICE_CHECK_URL=<lnbits  GET  /api/v1/payments/{payment_hash}>
LIGHTNING_INVOICE_API_KEY=<lnbits invoice key, sent as X-Api-Key>
```

Amounts are read from `amount` in **millisatoshis** (divided by 1000), with
`details/amount` and sats-native `amount_sat` / `value` as fallbacks.

Also required for activation:

```
FUSION_JWT_SECRET=<signs the activation JWT>
PUBLIC_BASE_URL=<public base for callbacks>     # GATEWAY_PUBLIC_BASE_URL also read
```

## 3. The constraint that actually blocks this: inbound liquidity

A Lightning node with **zero channels cannot receive**. The previous node was measured
at `0` peers and `0` channels, and invoice creation returned real BOLT11 while
settlement was blocked on inbound liquidity. Rebuilding the node is not sufficient —
you need channels with **inbound** capacity before a single payment can land.

Options, in order of doctrine fit:

1. **Self-hosted CLN/LND + LNbits on a small VPS** with a pruned `bitcoind`
   (`-prune=10000`). Sovereign, but needs a host with real RAM — OCI's E2.1.Micro
   (952 MB) cannot run it.
2. **Hosted node where you hold the macaroons** (non-custodial): you keep key control,
   the provider runs the hardware. This is compatible with the doctrine because
   custody stays with you.
3. **Buy inbound liquidity** from a market or open a channel to a well-connected node.

Never use a custodial processor (OpenNode / BitPay / Strike) as the invoice backend.

## 4. Verify it end to end

```bash
# pricing (expect 200 with the sats floor, not 503)
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"plan":"indie"}' https://api.conxian-labs.com/api/v1/billing/quote

# invoice (expect a real bolt11, never a simulated one)
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"plan":"indie"}' https://api.conxian-labs.com/api/v1/billing/subscribe

# settlement -> key (expect 200 only once the invoice is actually paid)
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"plan":"indie","tenant_id":"<id>","invoice_id":"<payment_hash>"}' \
  https://api.conxian-labs.com/api/v1/billing/verify
```

A response containing `lnbc-sim-` is the **simulated** backend. Treat it as not enabled.

## 5. Known gap

`POST /api/v1/billing/paystack/checkout` is mounted and validating but absent from
`/openapi.json` (39 routes published, this one not among them). It belongs to the dark
FIAT path. Document it or remove it before anyone treats it as supported.
