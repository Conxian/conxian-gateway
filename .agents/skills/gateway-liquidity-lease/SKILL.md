---
name: gateway-liquidity-lease
description: This skill should be used when working on community or third-party Lightning liquidity, inbound capacity, channel leases, Lightning Pool/Magma, or the gateway's liquidity lease quote/policy surface.
---

# Gateway liquidity lease

Governing decision: RFC-042R (`BOS-DEC-2026-12-09-RFC042`, `conxian-business#2681`). The only accepted community-liquidity mechanism is a **non-custodial channel lease** (Lightning Pool / Amboss Magma) or a **licensed partner**.

## Hard boundaries

- Conxian never holds LP keys or pools funds. The counterparty keeps custody and can close the channel unilaterally.
- Fixed fee for a fixed term only. Rejected: principal-plus-return, revenue share, pooled commitment, transferable receipt, principal guarantee, token.
- Professional/accredited counterparties only for fee-bearing leases until a written SA counsel opinion (`conxian-business#2682`) and, if retail is required, a licensed partner.
- No DLC escrow for fundraising; `conxian-gateway#1299` stays blocked.

## Code

- `internal/api/src/liquidity_lease.rs`: pure `LeasePolicy` + `quote()`; a quote-only `LeaseMarket` adapter; no keys, no channel opening, no persistence.
- Routes, mounted only when `LIQUIDITY_LEASE_ENABLED` is truthy:
  - `GET /api/v1/liquidity/lease/policy` — scope `read:settlement`.
  - `POST /api/v1/liquidity/lease/quote` — scope `read:settlement`; non-mutating; `200` accepted, `422` rejected.
- `LIQUIDITY_LEASE_POLICY_JSON` overrides the conservative default: max term 365 days, capacity 1,000,000–500,000,000 sats, fee ≤ 500 bps, retail fee leases rejected, no jurisdiction allowlist.
- `LIQUIDITY_LEASE_MARKET_URL` / `LIQUIDITY_LEASE_MARKET_TOKEN` enable an optional quote-only market call. A URL without a token, a 5xx, a 429, or a timeout fails closed (`503`/`502`/`504`); a market quote never authorizes opening a channel.
- A market quote must match the requested capacity and term and must not exceed the buyer's max fee; otherwise the gateway returns `502 lease_market_invalid_quote`.
- `internal/api/src/liquidity.rs` remains the read-only balance/rebalance surface; it never moves funds.
- `required_inbound_sats(DemandInputs)` sizes a lease against monthly payment volume; pure and saturating.

## Tests

`cargo test -p conxian_api --lib liquidity_lease` (26 tests, including WireMock success/500/429/timeout) and `cargo test -p conxian_api --lib auth` (scope coverage). Clippy must stay clean.

## When adding a lease rail

1. Keep the quote pure; do not add signing, channel opening, or persistence to `liquidity_lease.rs`.
2. The quote-only `HttpLeaseMarket` adapter is the boundary. Any execution adapter (opening a channel, paying a premium) needs its own review, sealed credentials, and must not take custody.
3. Update the auth scope matrix and coverage test for every new route.
4. Run the language audit: no "invest", "yield", "return", "deposit", "APY", "pool", "bond" in LP-facing copy (`conxian-business#2684`).
5. The counsel opinion (`conxian-business#2682`) and LP agreement (`#2683`) must exist before a retail or fee-bearing launch.
