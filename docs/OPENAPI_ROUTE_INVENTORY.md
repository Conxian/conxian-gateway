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

## Next step

Extend the same registry to the remaining 77 operations, starting with the private
institutional routes. Keep the `--check` guard and the `x-conxian-gated` /
`x-conxian-registered` distinction so a mounted route is never advertised as a live promise by
accident.

## Commands

```bash
python3 scripts/openapi_route_inventory.py          # regenerate
python3 scripts/openapi_route_inventory.py --check  # CI guard
```

CI: `.github/workflows/openapi-route-inventory.yml`.
