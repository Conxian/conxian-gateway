# Apple Pay and Google Pay through Paystack

Status: verified against Paystack's official documentation, 2026-12-12.
Decision: use Paystack's hosted checkout for the first wallet release. No gateway
code change is required; activation is a Paystack Dashboard and domain task.

> Payfast also supports Apple Pay and Google Pay on its hosted page. While the
> Paystack account is pending, enable the wallets in the Payfast dashboard and use
> the Payfast rail; see `docs/PAYFAST_SANDBOX.md`.

## Why this path

Paystack supports both wallets and exposes them inside the hosted checkout. The
gateway already returns the Paystack `authorization_url` from
`POST /api/v1/billing/paystack/checkout`, and `initialize_body` does not restrict
`channels`, so every channel enabled on the account is available. The existing
claim and webhook entitlement path is unchanged.

This keeps the gateway out of PCI scope and avoids storing or decrypting wallet
tokens. A direct Apple Pay / Google Pay integration remains an option for a
later branded checkout, but it is not needed to accept the wallets.

## Apple Pay activation

1. Enable international payments on the Paystack account. Apple Pay is only
   available after this step.
2. In the Paystack Dashboard, open **Settings → Preferences → Accept payments
   via** and enable **Apple Pay**, accepting the Apple Pay Platform Web Merchant
   Terms.
3. Open **Developers → Apple Pay → Add domain** and register every domain that
   serves checkout, including `www.conxian-labs.com` and any tenant checkout
   origin.
4. Download the domain verification file and host it at
   `https://<domain>/.well-known/<file>` with `Content-Type: application/text`.
   A different content type can make the payment fail.
5. Return to the Dashboard and click **Add Domain** to finish verification.
6. Keep the site on HTTPS. If an upstream firewall allow-lists outbound hosts,
   allow Apple's IP ranges.

Notes from Paystack:

- Apple Pay can be used for subscription payments but not for charge
  authorizations.
- The wallet option is only visible when the customer has Apple Pay set up with
  a card.
- Paystack supports Apple Pay on InlineJS v2; the hosted checkout needs no
  client library from the gateway.

## Google Pay activation

1. In the Paystack Dashboard, open **Developers → Google Pay** and turn Google
   Pay on.
2. For the hosted Paystack checkout, Paystack's own merchant profile is used, so
   no Google Pay & Wallet Console profile is required.
3. If Conxian later mounts a Google Pay button on its own domain, create a
   Google Pay & Wallet Console account, choose a `WEB` integration with the
   `GATEWAY` type, add every site that shows the button, and publish the
   integration to `PRODUCTION`. Paystack's docs require this before a
   own-domain button will work.
4. Keep **Cards** enabled alongside Google Pay.

Notes from Paystack:

- South African cards can use both `CRYPTOGRAM_3DS` and `PAN_ONLY`. Paystack
  prioritises `CRYPTOGRAM_3DS` on Android and Chromium and falls back to
  `PAN_ONLY` elsewhere.
- Paystack sets `allowedCardNetworks`; Visa and Mastercard are the only
  supported networks.
- The payment request button requires `@paystack/inline-js` 2.26.0 or later if
  Conxian mounts its own button.

## Gateway integration

No code change:

- `POST /api/v1/billing/paystack/checkout` already creates a server-priced
  hosted checkout and returns `authorization_url` plus a one-time claim token.
- The hosted page shows Apple Pay and Google Pay when the account and device
  support them.
- The Paystack webhook and `/billing/paystack/claim` mint the managed key exactly
  once; wallet payments use the same events.

If a future release mounts wallet buttons directly, keep the server-side price
and claim-token rules; only the presentation layer changes.

## Verification checklist

- [ ] Paystack account is enabled for international payments (Apple Pay prerequisite).
- [ ] Apple Pay is enabled in Dashboard preferences.
- [ ] Every checkout domain is registered and verified; the `.well-known` file is served with `Content-Type: application/text`.
- [ ] Google Pay is enabled in the Dashboard.
- [ ] Test-mode checkout on Safari/iOS shows Apple Pay and completes a payment.
- [ ] Test-mode checkout on Chrome/Android shows Google Pay and completes a payment.
- [ ] Each wallet payment yields exactly one claim and one managed key.
- [ ] A replayed claim token does not mint a second key.
- [ ] No wallet token or card data appears in gateway logs.

## Direct integration (optional, later)

Use this only if Conxian needs its own wallet branding or a wallet button outside
the Paystack checkout.

- Apple: Apple Developer organization enrollment, Merchant ID, processing
  certificate, domain verification. The D-U-N-S number is sealed in the
  organization vault as `conxian-duns-number`.
- Google: Google Pay & Wallet Console merchant profile, `WEB`/`GATEWAY`
  integration, all button origins, `PRODUCTION` publication.
- The gateway would receive the encrypted wallet token and forward it to a
  processor that can decrypt or accept it. This raises PCI and key-management
  scope, so it needs a separate design review.

## References

- Paystack Apple Pay: <https://paystack.com/docs/payments/apple-pay>
- Paystack Google Pay: <https://paystack.com/docs/payments/google-pay>
- Paystack Apple Pay support: <https://support.paystack.com/en/articles/2132418>
- Paystack Google Pay support: <https://support.paystack.com/en/articles/10458754>
- Apple Pay on the Web: <https://developer.apple.com/apple-pay/>
- Google Pay API: <https://developers.google.com/pay/api/web>
