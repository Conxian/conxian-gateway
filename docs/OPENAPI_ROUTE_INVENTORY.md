# OpenAPI route inventory

`scripts/openapi_route_inventory.py` parses the mounted router and the published OpenAPI
document. It writes `docs/openapi-route-inventory.json`. `--check` fails when the inventory is
stale or when a published path/method is not mounted.

This is the first slice of `conxian-gateway#1196`. It measures the gap; it does **not** close
the issue and does not generate the document.

## Current state (2026-12-09)

| Measure | Count |
|---|---|
| Mounted operations (router) | 133 |
| Published operations (`/openapi.json`) | 31 |
| Published paths | 29 |
| Gated operations (`x-conxian-gated`) | 3 |
| Registered but not live (`x-conxian-registered`) | 3 |
| Mounted but not published | 97 |
| Published but not mounted | 0 |

The live liveness/readiness, protocol-fee meter, build-identity and `.well-known` discovery
operations are now published. The card checkout routes are declared in
`x-conxian-registered` with `status: registered, awaiting verification`; they are not
advertised in `paths` until the rail is live. The Genesis Credits ledger remains in
`x-conxian-gated`.

The 97 remaining unpublished operations are listed in `docs/openapi-route-inventory.json`,
grouped by router (`private_routes`, `managed_routes`, `alex_routes`, `bitflow_routes`,
`admin_routes`, `public_routes`, `root`).

## Next step

Replace the hand-written `internal/api/src/discovery.rs` document with a route registry
(method, path, operation id, summary, auth plane, config gate) shared by the router and the
document, then publish the remaining public/agent operations and mark gated groups explicitly.
Keep the `--check` guard so the document cannot drift again.

## Commands

```bash
python3 scripts/openapi_route_inventory.py          # regenerate
python3 scripts/openapi_route_inventory.py --check  # CI guard
```

CI: `.github/workflows/openapi-route-inventory.yml`.
