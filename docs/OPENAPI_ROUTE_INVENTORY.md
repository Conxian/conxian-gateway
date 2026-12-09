# OpenAPI route inventory

`scripts/openapi_route_inventory.py` parses the mounted router and the published OpenAPI
document. It writes `docs/openapi-route-inventory.json`. `--check` fails when the inventory is
stale or when a published path/method is not mounted.

This is the first slice of `conxian-gateway#1196`. It measures the gap; it does **not** close
the issue and does not generate the document.

## Current state (2026-12-09)

| Measure | Count |
|---|---|
| Mounted operations (router + registry) | 133 |
| Published operations (`/openapi.json`) | 39 |
| Published paths | 37 |
| Gated operations (`x-conxian-gated`) | 13 |
| Registered but not live (`x-conxian-registered`) | 5 |
| Mounted but not published | 77 |
| Published but not mounted | 0 |

The agent surface is now registry-driven. `internal/api/src/route_registry.rs` declares each
route once; the router mounts it from `RouteSpec::build` and `discovery.rs` renders the same
entry. Live agent operations, including the metered NWC relay and machine RWA verification, are
published; execution-disabled swaps and the card rail are declared in `x-conxian-registered`;
payment control is declared in `x-conxian-gated` behind `PAYMENT_CONTROL_ENABLED`.

The 77 remaining unpublished operations are listed in `docs/openapi-route-inventory.json`,
grouped by router (`private_routes`, `managed_routes`, `admin_routes`, `root`, and the
remaining public/agent surface).

## Boundary

The 77 unpublished rows are intentionally **not** published in `/openapi.json`. The owner
decided the private institutional surface stays in private repositories for now; its private
inventory is `conxian-business/docs/api/PRIVATE_GATEWAY_SURFACE_2026_12_09.md`. The public
document stops at the public/agent surface. This inventory still measures the full router so
drift remains visible.

## Private draft

The 77 unpublished rows have a private draft in
`conxian-business/docs/api/private-gateway-openapi.json`. As of 2026-12-09 it carries 142
component schemas: 60 typed operations and 17 raw XML/EDI operations, with no typed-reference or
placeholder operations. Static schema conformance, 12 positive/negative schema journeys and 21
live non-production HTTP cases pass in
`conxian-business/docs/api/qualification/private-gateway-schema-conformance.json` and
`conxian-business/docs/api/qualification/private-gateway-live-journeys.json`. A production tenant
run, a paid x402 journey and partner acceptance are still missing, so every operation remains
`not-qualified`.

## Next step

Migrate the remaining **public** operations into the same registry. Do not add the 77 private
rows to the public document; they stay in the private inventory. Keep the `--check` guard and
the `x-conxian-gated` / `x-conxian-registered` distinction so a mounted route is never
advertised as a live promise by accident.

## Commands

```bash
python3 scripts/openapi_route_inventory.py          # regenerate
python3 scripts/openapi_route_inventory.py --check  # CI guard
```

CI: `.github/workflows/openapi-route-inventory.yml`.
