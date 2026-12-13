# OpenAPI route inventory

`scripts/openapi_route_inventory.py` parses the mounted router and the published OpenAPI
document. It writes `docs/openapi-route-inventory.json`. `--check` fails when the inventory is
stale or when a published path/method is not mounted.

This closed the public-surface portion of `conxian-gateway#1196`: `/openapi.json` is now
generated from the router registry (`internal/api/src/route_registry.rs`), and the inventory
parses the registry macros directly. The remaining unpublished rows are the private
institutional surface, which stays out of the public document by design.

## Current state (2026-12-13)

| Measure | Count |
|---|---|
| Mounted operations (router + registry) | 139 |
| Published operations (`/openapi.json`) | 41 |
| Published paths | 39 |
| Gated operations (`x-conxian-gated`) | 13 |
| Registered but not live (`x-conxian-registered`) | 6 |
| Mounted but not published | 80 |
| Published but not mounted | 0 |

The document `paths` object starts empty in `discovery.rs` and is filled entirely from the
registry, so "published but not mounted" cannot occur for the registry surface. The 80
unpublished rows are the private/bearer institutional surface plus the webhook/device/
contribution routers that stay out of the public document (see Boundary).

### Historical (2026-12-09, first slice)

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

The 80 unpublished operations are listed in `docs/openapi-route-inventory.json`, grouped by
router (`private_routes`, `admin_routes`, `managed_routes`, webhook/device/contribution).

## Boundary

The 80 unpublished rows are intentionally **not** published in `/openapi.json`. The owner
decided the private institutional surface stays in private repositories for now; its private
inventory is `conxian-business/docs/api/PRIVATE_GATEWAY_SURFACE_2026_12_09.md`. The public
document stops at the public/agent surface. This inventory still measures the full router so
drift remains visible.

## Private draft

The 80 unpublished rows have a private draft in
`conxian-business/docs/api/private-gateway-openapi.json`. As of 2026-12-09 it carries 142
component schemas: 60 typed operations and 17 raw XML/EDI operations, with no typed-reference or
placeholder operations. Static schema conformance, 12 positive/negative schema journeys and 21
live non-production HTTP cases pass in
`conxian-business/docs/api/qualification/private-gateway-schema-conformance.json` and
`conxian-business/docs/api/qualification/private-gateway-live-journeys.json`. A production tenant
run, a paid x402 journey and partner acceptance are still missing, so every operation remains
`not-qualified`.

## Next step

The public/agent surface is now registry-generated. Remaining work is qualification, not
publication: keep the private rows in the private inventory, and update
`scripts/openapi_route_inventory.py` alongside any new registry macro so `--check` keeps
passing (it now parses the `get_route_doc!`/`post_route_doc!`/`get_root_route_doc!`/
`get_for_doc!`/`post_for_doc!`/`delete_for_doc!` family). Keep the `x-conxian-gated` /
`x-conxian-registered` distinction so a mounted route is never advertised as a live promise by
accident.

## Commands

```bash
python3 scripts/openapi_route_inventory.py          # regenerate
python3 scripts/openapi_route_inventory.py --check  # CI guard
```

CI: `.github/workflows/openapi-route-inventory.yml`.
