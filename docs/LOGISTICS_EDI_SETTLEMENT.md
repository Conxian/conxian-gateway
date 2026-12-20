# Logistics EDI settlement ingress

**Date:** 2026-12-20
**Status:** implemented ingress; settlement provenance only
**Issues:** #1609; org tracker `Conxian/.github-private#223`

## Routes

The gateway accepts an EDI purchase order on two POST routes:

- `/ingress/edi`
- `/supply/edi`

Both call `ingress_edi_purchase_order` in `internal/api/src/handlers.rs`. Both are mounted under `/api/v1` (for example `/api/v1/supply/edi`).

## Handler sequence

1. `enforce_ingress_trust_policy` reads the trust metadata header. A missing header is rejected with `403`; a blocked decision is rejected by the policy.
2. `normalize_edi_purchase_order_ingress` (`internal/compliance/src/zkc.rs`) requires a non-empty `po_number` and builds the settlement envelope.
3. `screen_sanctions` rejects a match with `403`.
4. The handler returns `status: "INGESTED"`, the `document_hash`, `merkle_target: "mmr_nodes"` and the envelope.

## Payload

`conxian_core::EdiPurchaseOrderPayload` (`pkg/conxian-core/src/settlement.rs`):

| Field | Meaning |
|:--|:--|
| `po_number` | purchase-order identifier; required |
| `buyer_id`, `seller_id` | counterparties |
| `total_amount`, `currency` | commercial total |
| `line_items_count` | line count |
| `document_raw` | raw document text |

`document_hash` is SHA-256 over `po_number`, `buyer_id`, `seller_id` and `document_raw`. It is a content commitment, not a signature.

## Normalized envelope

- `source = SettlementSource::EdiPurchaseOrder`
- `transaction_id = EDI-PO-<po_number>`
- `status = Ingested`
- `rail = MERKLE_TREE_STORAGE` (global)
- `industrial_intent.sector = LOGISTICS_SUPPLY`
- `industrial_intent.project_id = po_number`
- `l402_payment_required = false`

`ServiceCategory::Delivery` in the same module classifies autonomous delivery and logistics work.

## Failure modes

| Condition | Result |
|:--|:--|
| Missing trust metadata header | `403` |
| Trust policy block | rejected by policy |
| Empty `po_number` | `400` |
| Sanctions match | `403` |
| Malformed payload | `400` |

No silent fallback: the handler returns the error instead of a synthetic settlement.

## Boundary

This is settlement provenance for a commercial document. It does not:

- book a shipment or select a carrier;
- quote a freight rate;
- render a label;
- guarantee delivery, customs clearance or insurance.

Those belong to the market `LogisticsSurface` (`conxian_market`, #547/#548) and a future carrier adapter. The business BOS supply-chain pipeline (`docs/architecture/BOS_SUPPLY_CHAIN_VERIFICATION_AND_PROOF_PIPELINE.md`) consumes signed checkpoints for the physical movement.

## Evidence boundary

The code and integration tests exist. Integration coverage: `test_enterprise_workflow_3_logistics_edi_purchase_order` in `cmd/gateway/tests/enterprise_integration_tests.rs`. This document records the route and its limits; it does not claim a production EDI partner, a carrier integration or a delivery SLA.

## Related

- Org map: `Conxian/.github-private#223`.
- Market surface: #547/#548.
- Business BOS pipeline: `docs/architecture/BOS_SUPPLY_CHAIN_VERIFICATION_AND_PROOF_PIPELINE.md`.
- Gateway issue: #1609.
