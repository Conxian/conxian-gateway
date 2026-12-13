# Payment wallet rails: Apple Pay, Google Pay, Payfast

Status: research + enrollment checklist. No credentials are stored here.
Date: 2026-12-12

## Current state

| Rail | State | Where |
|---|---|---|
| Paystack | Implemented, opt-in | `internal/api/src/paystack_checkout.rs`, `mor_webhook.rs` |
| Payfast | Implemented, sandbox-first, opt-in (PR #1351) | `internal/api/src/payfast.rs`, `docs/PAYFAST_SANDBOX.md` |
| Apple Pay | Available via Payfast and Paystack hosted checkout; enable in the merchant dashboard | `docs/PAYFAST_SANDBOX.md`, `docs/PAYSTACK_WALLETS.md` |
| Google Pay | Available via Payfast and Paystack hosted checkout; enable in the merchant dashboard | `docs/PAYFAST_SANDBOX.md`, `docs/PAYSTACK_WALLETS.md` |

The gateway already has the pieces a wallet rail needs: server-side pricing, one-time
claim tokens, a durable key store, and fail-closed configuration. A wallet rail should
reuse those, not add a second entitlement path.

## Decision to make first: PSP-hosted or direct

Apple Pay and Google Pay are wallet *presentation* layers. A payment still settles
through a processor.

1. **PSP-hosted wallets (preferred first step).** Paystack, Paddle, or another PSP
   presents Apple Pay / Google Pay inside its hosted checkout. The gateway keeps the
   existing checkout + claim flow and adds no card data. This is the smallest change
   and the lowest PCI scope. Paystack supports both wallets, including South African
   cards; see `docs/PAYSTACK_WALLETS.md` for the activation runbook. Payfast also
   supports both wallets on its hosted page, so the Payfast rail can cover cards,
   EFT, and wallets without waiting for Paystack.
2. **Direct wallet integration.** The gateway (or a payment service) creates the
   `ApplePaySession` / `PaymentDataRequest`, receives the encrypted wallet token, and
   forwards it to a processor that can decrypt or accept it. This needs merchant
   certificates, domain verification, and a processor that supports wallet tokens.

Confirm with the chosen PSP whether Apple Pay and Google Pay are enabled for the
Conxian account, currency (ZAR), and channel before building a direct integration.

## Apple Pay direct-integration checklist (optional)

The D-U-N-S number is required for organization enrollment. It is sealed in the
organization vault as `conxian-duns-number`.

### Account and identifiers

- [ ] Enroll the organization in the Apple Developer Program (organization type).
      Legal entity name, D-U-N-S, website, and verification contact must match.
- [ ] Create an Apple Merchant ID, e.g. `merchant.com.conxian.gateway`.
- [ ] Create a Payment Processing certificate for the Merchant ID.
- [ ] If the PSP decrypts tokens, upload the PSP's CSR and let the PSP hold the
      processing certificate instead.
- [ ] Register and verify every checkout domain (`api.conxian-labs.com`,
      `www.conxian-labs.com`, and any tenant-hosted checkout origin).
- [ ] Record the Merchant ID, certificate expiry, and domain list in the vault
      coverage matrix.

### Integration

- [ ] Decide who decrypts `PKPaymentToken`: the PSP or the gateway.
- [ ] If the gateway decrypts: implement the `paymentData` decryption with the
      merchant identity certificate and the PSP's ephemeral public key.
- [ ] If the PSP decrypts: send the token to the PSP's wallet endpoint and keep the
      existing hosted-checkout entitlement flow.
- [ ] Server-side price only. The client sends a tenant and an email, never an amount.
- [ ] Validate the Apple Pay payment sheet total against the server quote before
      authorizing.
- [ ] Handle `onvalidatemerchant`, `onpaymentauthorized`, and cancellation paths.
- [ ] Add sandbox test cards / Apple Pay sandbox tester accounts.

### Acceptance criteria

- [ ] Sandbox Apple Pay purchase mints exactly one managed key.
- [ ] A replayed `PKPaymentToken` or claim token does not mint a second key.
- [ ] A tampered amount or currency is rejected server-side.
- [ ] Domain verification fails closed for unlisted origins.
- [ ] No card or wallet token is logged.

## Google Pay direct-integration checklist (optional)

### Account and identifiers

- [ ] Register the business in the Google Pay Business Console (or Play Console
      organization account). Business verification can use the same D-U-N-S.
- [ ] Obtain a Google Merchant ID.
- [ ] Confirm the PSP supports Google Pay token processing for ZAR.
- [ ] Add the production and test origins to the Google Pay API configuration.

### Integration

- [ ] Build `PaymentDataRequest` with `apiVersion`, `apiVersionMinor`, allowed card
      networks, and `tokenizationSpecification` matching the PSP.
- [ ] Load Google Pay in `TEST` environment first; switch to `PRODUCTION` only after
      the PSP confirms the merchant configuration.
- [ ] Send the `PaymentMethodToken` to the PSP (or decrypt it if the gateway is the
      processor).
- [ ] Reuse the server-side quote, claim-token, and key-mint path.
- [ ] Validate `paymentMethodData.info.cardNetwork` and the token against the PSP
      response before minting.

### Acceptance criteria

- [ ] `TEST` environment purchase mints exactly one managed key.
- [ ] A tampered `transactionInfo.totalPrice` is rejected against the server quote.
- [ ] Unsupported card networks fail closed.
- [ ] No wallet token is logged.

## Payfast (direct integration)

Payfast is a South African processor with a hosted form and an ITN webhook. It is not
a wallet rail, but it is part of the same card checkout surface. It is implemented in
`internal/api/src/payfast.rs`; `docs/PAYFAST_SANDBOX.md` is the sandbox runbook. It is implemented in
`internal/api/src/payfast.rs`; see `docs/PAYFAST_SANDBOX.md` for the sandbox runbook.

- Checkout: signed form POST to `/eng/process` (sandbox: `sandbox.payfast.co.za`).
- Signature: MD5 over non-blank fields in the documented order, URL-encoded with
  uppercase hex and spaces as `+`, then `&passphrase=...` when a passphrase is set.
- ITN: form POST to `notify_url`; verify the signature in received order, confirm
  the payload server-to-server at `/eng/query/validate` and require `VALID`, then
  check merchant ID, `payment_status=COMPLETE`, amount, and `pf_payment_id`
  uniqueness.
- Entitlement: reuse the claim-token flow. The ITN marks the claim paid; the return
  page exchanges the claim token for a key.

## Security and compliance

- Keep the gateway out of PCI scope where possible: prefer PSP-hosted wallet sheets
  and hosted checkout.
- Never accept a client-supplied price, currency, or plan.
- Verify every webhook signature over the exact raw body.
- Make every entitlement idempotent on the provider event ID.
- Store only ciphertext or hashes; never log wallet tokens, card data, or API keys.
- Put merchant certificates and passphrases in the vault, not in the repository.

## References

- Apple Pay on the Web: <https://developer.apple.com/apple-pay/>
- Apple Pay JS: <https://developer.apple.com/documentation/applepayjs>
- Apple Merchant ID setup: <https://developer.apple.com/help/account/configure-app-capabilities/configure-apple-pay/>
- Google Pay API: <https://developers.google.com/pay/api/web>
- Google Pay Business Console: <https://pay.google.com/business/console>
- Payfast developer docs: <https://developers.payfast.co.za/docs>
- Paystack hosted checkout: <https://paystack.com/docs/payments/accept-payments/>
