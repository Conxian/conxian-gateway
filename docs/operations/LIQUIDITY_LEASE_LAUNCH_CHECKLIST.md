# Liquidity lease launch checklist

Operational gates for the RFC-042R community liquidity lease. This is not legal
advice; the counsel opinion is the gate.

## 1. Decision and policy

- [ ] RFC-042R (`BOS-DEC-2026-12-09-RFC042`) and ADR-010 are the governing records.
- [ ] Tracker `conxian-business#2681` is current.
- [ ] No community bond, pool, fee-share, transferable receipt, principal guarantee, or token is proposed.

## 2. Legal and contract gates

- [ ] Written SA counsel opinion (`conxian-business#2682`) is on file.
- [ ] LP service agreement and risk disclosure (`#2683`) are counsel-reviewed and checked in.
- [ ] Professional/accredited eligibility and sanctions screening are defined (`#2684`).
- [ ] Exchange-control and tax review is complete for SA and any offshore counterparty.
- [ ] Jurisdiction allowlist and geofencing are configured.

## 3. Technical invariants

- [ ] `internal/api/src/liquidity_lease.rs` accepts only `fixed_fee_service`.
- [ ] Rejected by construction: principal-plus-return, revenue share, pooled commitment, transferable receipt, principal guarantee, and retail fee leases.
- [ ] The gateway holds no keys, opens no channels, and moves no sats.
- [ ] `LIQUIDITY_LEASE_ENABLED` is off by default; `LIQUIDITY_LEASE_POLICY_JSON` is reviewed.
- [ ] `GET /api/v1/liquidity/lease/policy` and `POST /api/v1/liquidity/lease/quote` are scoped `read:settlement` and covered by the auth test.
- [ ] Demand sizing (`required_inbound_sats`) is used to size the lease against checkout volume (`conxian-gateway#407`).
- [ ] `LIQUIDITY_LEASE_MARKET_URL` / `LIQUIDITY_LEASE_MARKET_TOKEN` are quote-only; the adapter sends no keys, opens no channels, and persists nothing.
- [ ] Market 5xx, 429, and timeout fail closed (`502`/`503`/`504`); WireMock tests cover success, 500, 429, and timeout.
- [ ] A market quote above the buyer's max fee or with a mismatched capacity/term is rejected (`502`).

## 4. Evidence

- [ ] Lightning node is online and caught up (`#1232`).
- [ ] Checkout returns a real BOLT11 invoice and `verify` fails closed until settlement (`#407`).
- [ ] A professional counterparty completes a quote and a lease in a non-production environment.
- [ ] No LP funds are held by Conxian at any point.
- [ ] Language audit passes: no "invest", "yield", "return", "earn", "deposit", "APY", "pool", "bond", or "fund" in LP-facing copy.

## 5. Non-goals (prohibited)

- Prohibited: community bond or pooled commitment.
- Prohibited: fee-share or transferable receipt.
- Prohibited: principal guarantee or fixed return.
- Retail fee-bearing leases before a licensed partner exists.
- DLC escrow for fundraising (`conxian-gateway#1299` remains blocked).
