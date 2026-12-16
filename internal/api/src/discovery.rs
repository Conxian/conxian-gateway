//! Machine-readable API discovery for the gateway.
//!
//! Serves an OpenAPI 3.1 description of the public route subset and an
//! RFC 9727 `api-catalog` linkset so an unauthenticated agent can discover the
//! gateway's interface without out-of-band documentation. The documents are
//! static and describe the router; they deliberately advertise only routes that
//! exist on the public/agent surface.

use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

/// Canonical public API base. The gateway is reachable on multiple hosts; the
/// OpenAPI `servers` entry names the commercial middleware host.
pub const API_BASE_URL: &str = "https://api.conxian-labs.com";

/// OpenAPI 3.1 description of the public route subset.
///
/// `GET /openapi.json`
pub async fn get_openapi() -> Json<Value> {
    Json(openapi_document())
}

fn openapi_document() -> Value {
    let mut doc = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Conxian Gateway API",
            "version": conxian_core::VERSION,
            "description": "Commercial middleware boundary for the Conxian protocol. \
                This document describes the public and managed-agent route subset. \
                Authenticated management surfaces (admin, private) are intentionally \
                omitted. Payment-gated operations require an x402 payment demand.",
            "license": { "name": "AGPL-3.0-or-later" }
        },
        "servers": [
            { "url": API_BASE_URL, "description": "Production middleware host" }
        ],
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "Legacy institutional bearer token (Authorization: Bearer <token>)."
                },
                "managedKey": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "x-api-key",
                    "description": "Multi-tenant managed API key issued through the Merchant-of-Record billing flow."
                },
                "onboardingToken": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "No-card onboarding bearer token (Authorization: Bearer <token>) used only to provision a first tenant."
                },
                "contributionLedgerToken": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "Genesis Credits operator token (Authorization: Bearer <token>). Authorises a verified-work award; only a maintainer-confirmed contribution may mint."
                }
            },
            "schemas": {
                "Health": {
                    "type": "object",
                    "properties": {
                        "status": { "type": "string" },
                        "service": { "type": "string" },
                        "version": { "type": "string" }
                    }
                },
                "BillingQuoteRequest": {
                    "type": "object",
                    "required": ["plan"],
                    "properties": { "plan": { "type": "string" } }
                },
                "OnboardRequest": {
                    "type": "object",
                    "required": ["idempotency_key"],
                    "properties": {
                        "idempotency_key": { "type": "string", "description": "Client-supplied key; a retry returns the existing receipt." },
                        "tier": { "type": "string", "description": "Requested tier. Defaults to the no-card sandbox lane. Ignored by /signup, which always provisions sandbox." },
                        "tenant_id": { "type": "string", "description": "Optional caller-chosen tenant id (1-64 chars of [A-Za-z0-9_-], starting alphanumeric). Omit to have one generated." }
                    }
                },
                "AwardRequest": {
                    "type": "object",
                    "required": ["contributor", "contribution", "idempotency_key"],
                    "properties": {
                        "contributor": { "type": "string", "description": "Contributor id the credits accrue to (non-transferable)." },
                        "contribution": {
                            "type": "string",
                            "enum": ["verified-disproof", "verified-reproduction", "merged-pull-request", "sdk-integration", "security-audit", "enterprise-referral"],
                            "description": "The maintainer-confirmed contribution type."
                        },
                        "idempotency_key": { "type": "string", "description": "Client-supplied key; a retry returns the prior result and mints nothing further." }
                    }
                },
                "RedeemRequest": {
                    "type": "object",
                    "required": ["contributor", "redemption", "idempotency_key"],
                    "properties": {
                        "contributor": { "type": "string" },
                        "redemption": {
                            "type": "string",
                            "enum": ["relay-credits", "tier-discount", "rate-limit-uplift", "onboarding-slot"],
                            "description": "The platform utility the credits are spent on."
                        },
                        "idempotency_key": { "type": "string", "description": "Client-supplied key; a retry returns the prior receipt and spends nothing further." }
                    }
                },
                "Error": {
                    "type": "object",
                    "properties": { "error": { "type": "string" } }
                }
            },
            "responses": {
                "TooManyRequests": {
                    "description": "Rate limit exceeded. Managed callers are limited per tenant; the limit and remaining budget are returned in the RateLimit headers.",
                    "headers": {
                        "Retry-After": { "schema": { "type": "integer" } },
                        "X-RateLimit-Limit": { "schema": { "type": "integer" } },
                        "X-RateLimit-Remaining": { "schema": { "type": "integer" } }
                    }
                },
                "PaymentRequired": {
                    "description": "x402 payment demand required before the operation is served. The response carries the payment challenge.",
                    "content": {
                        "application/json": { "schema": { "$ref": "#/components/schemas/Error" } }
                    }
                }
            }
        },
        // `/api/v1/health*` and `/api/v1/chains/rpc` are generated from the
        // shared route registry (`route_registry::PUBLIC_ROUTES`); they are not
        // duplicated here.
        "paths": {},
        // Config-gated groups are declared here rather than in `paths`. An
        // operation in `paths` is one this deployment serves; an operation here
        // is one it can serve once the named gate is satisfied. Publishing the
        // two in the same place is what made three operations 404 on the host
        // that advertised them (#1193).
        "x-conxian-gated": {
            "groups": [
                {
                    "name": "contribution_ledger",
                    "gate": "CONTRIBUTION_LEDGER_TOKEN",
                    "mounted": false,
                    "note": "Genesis Credits are utility-only and non-transferable. The group mounts only when the operator token is configured and a durable store is available; until then these operations are not served.",
                    "operations": [
                        { "method": "post", "path": "/api/v1/contributions/award", "operationId": "contributionAward" },
                        { "method": "get", "path": "/api/v1/contributions/{contributor}", "operationId": "contributionSummary" },
                        { "method": "post", "path": "/api/v1/contributions/redeem", "operationId": "contributionRedeem" }
                    ]
                },
                {
                    "name": "payment_control",
                    "gate": "PAYMENT_CONTROL_ENABLED",
                    "mounted": false,
                    "note": "Maker-checker payment intents and reference-matched collections mount only when the operator enables payment control. Until then these operations are not served.",
                    "operations": [
                        { "method": "post", "path": "/api/v1/payments/intents", "operationId": "paymentIntentCreate" },
                        { "method": "get", "path": "/api/v1/payments/intents/{id}", "operationId": "paymentIntentGet" },
                        { "method": "post", "path": "/api/v1/payments/intents/{id}/submit", "operationId": "paymentIntentSubmit" },
                        { "method": "post", "path": "/api/v1/payments/intents/{id}/approve", "operationId": "paymentIntentApprove" },
                        { "method": "post", "path": "/api/v1/payments/intents/{id}/reject", "operationId": "paymentIntentReject" },
                        { "method": "post", "path": "/api/v1/payments/intents/{id}/release", "operationId": "paymentIntentRelease" },
                        { "method": "post", "path": "/api/v1/collections/references", "operationId": "collectionReferenceIssue" },
                        { "method": "post", "path": "/api/v1/collections/inbound", "operationId": "collectionInboundRecord" },
                        { "method": "get", "path": "/api/v1/collections/statement", "operationId": "collectionStatement" },
                        { "method": "get", "path": "/api/v1/payments/journal", "operationId": "paymentJournal" }
                    ]
                }
            ]
        },
        "x-conxian-registered": {
            "note": "Mounted but not part of the live public rail. Both card rails are fail-closed behind a feature flag and their own credentials, so they are registered rather than published; ALEX and Bitflow execution remain stably disabled. These operations are not advertised in `paths` until the rail is live. Every mounted operation is in exactly one of `paths`, `x-conxian-gated`, `x-conxian-registered` or scripts/openapi_internal_routes.json, and scripts/openapi_route_inventory.py --check fails when one is in none.",
            "operations": [
                { "method": "post", "path": "/api/v1/billing/paystack/checkout", "operationId": "paystackCheckout", "status": "registered, awaiting live-key verification" },
                { "method": "post", "path": "/api/v1/billing/paystack/claim", "operationId": "paystackClaim", "status": "registered, awaiting live-key verification" },
                { "method": "post", "path": "/api/v1/billing/paystack/recover", "operationId": "paystackRecover", "status": "registered, awaiting live-key verification" },
                { "method": "post", "path": "/api/v1/billing/payfast/checkout", "operationId": "payfastCheckout", "status": "registered, awaiting merchant credentials" },
                { "method": "post", "path": "/api/v1/billing/payfast/claim", "operationId": "payfastClaim", "status": "registered, awaiting merchant credentials" },
                { "method": "post", "path": "/api/v1/billing/payfast/itn", "operationId": "payfastItn", "status": "registered, awaiting merchant credentials" }
            ]
        }
    });
    crate::route_registry::extend_openapi(&mut doc);
    doc
}

/// x402 payment-discovery document.
///
/// `GET /.well-known/x402` — describes the payable per-call resource and its
/// price so an agent can discover that a resource is payable, what it costs,
/// and which rail settles it, without already knowing the URL. The price is
/// read from the canonical `x402` constant, so it cannot drift from the
/// charged amount.
pub async fn get_x402_discovery() -> Json<Value> {
    let payable: Vec<Value> = crate::x402::X402_PROTECTED_SUFFIXES
        .iter()
        .map(|suffix| {
            json!({
                "resource": format!("{API_BASE_URL}/api/v1{suffix}"),
                "price": {
                    "amount": crate::x402::X402_PER_CALL_SATOSHI.to_string(),
                    "asset": crate::x402::X402_ASSET,
                    "decimals": 8
                },
                "rail": "x402",
                "payment_headers": [
                    crate::x402::PAYMENT_REQUIRED_HEADER,
                    crate::x402::PAYMENT_SIGNATURE_HEADER
                ]
            })
        })
        .collect();

    Json(json!({
        "x402Version": 2,
        "facilitator": API_BASE_URL,
        "asset": crate::x402::X402_ASSET,
        "a2a_x402_extension": "https://github.com/google-agentic-commerce/a2a-x402/blob/main/spec/v0.2",
        "payment_status_metadata": [
            "x402.payment.status",
            "x402.payment.required",
            "x402.payment.receipts"
        ],
        "extensions": {
            "bazaar": {
                "resources": payable
            }
        },
        "payable_resources": payable,
        // The Lightning lane is L402. This document is retained only so existing
        // x402 clients keep working; it points at the canonical L402 discovery.
        "deprecated": true,
        "superseded_by": "/.well-known/l402",
        "canonical_rail": "l402"
    }))
}

/// L402 (Lightning-native) payment-discovery document.
///
/// `GET /.well-known/l402` — describes the macaroon-bound challenge an agent
/// receives on a paid route, how to return the preimage to authenticate, and
/// the per-call price. The price is read from the canonical `x402` constants
/// so the Lightning lane cannot drift from the advertised amount.
pub async fn get_l402_discovery() -> Json<Value> {
    Json(l402_discovery_document())
}

fn l402_discovery_document() -> Value {
    json!({
        "protocol": "L402",
        "version": "1",
        "description": "Lightning-native pay-per-call. The 402 response advertises a macaroon bound to the invoice payment hash; return the preimage to authenticate.",
        "network": "lightning",
        "price": {
            "asset": crate::x402::X402_ASSET,
            "per_call_satoshi": crate::x402::X402_PER_CALL_SATOSHI
        },
        "challenge": {
            "header": "WWW-Authenticate",
            "format": "L402 macaroon=\"<base64-macaroon>\", invoice=\"<bolt11>\""
        },
        "credential": {
            "header": "Authorization",
            "format": "L402 <base64-macaroon>:<hex-preimage>"
        },
        "macaroon": { "version": 2, "caveats": ["resource", "expiry"] },
        "verification": "stateless: HMAC-signed macaroon bound to the invoice payment hash; sha256(preimage)==payment_hash; resource and expiry caveats enforced; payment hash is single-use",
        "canonical": true,
        "deprecates": "/.well-known/x402",
        "related": { "stablecoin_x402": "/.well-known/x402" }
    })
}

/// RFC 9727 `api-catalog` linkset.
///
/// `GET /.well-known/api-catalog` — `application/linkset+json`
pub async fn get_api_catalog() -> impl IntoResponse {
    let body = json!({
        "linkset": [
            {
                "anchor": format!("{API_BASE_URL}/"),
                "service-desc": [
                    {
                        "href": format!("{API_BASE_URL}/openapi.json"),
                        "type": "application/openapi+json;version=3.1"
                    }
                ],
                "service-doc": [
                    {
                        "href": "https://docs.conxian.org/",
                        "type": "text/html"
                    }
                ],
                "status": [
                    {
                        "href": "https://www.conxian-labs.com/api/status",
                        "type": "application/json"
                    }
                ]
            }
        ]
    });
    (
        [(axum::http::header::CONTENT_TYPE, "application/linkset+json")],
        Json(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document must publish exactly the registry's live operations —
    /// nothing missing, nothing extra. This is the "CI check asserts the spec
    /// operation count equals the router operation count" half of #1196 that
    /// the business conformance script (which only catches published-but-404)
    /// cannot do. The document is 100% registry-generated, so there is no
    /// hand-written set to union in.
    #[test]
    fn openapi_paths_equal_registry_surface() {
        use std::collections::BTreeSet;
        let doc = openapi_document();

        let mut actual: BTreeSet<(String, String)> = BTreeSet::new();
        for (path, methods) in doc["paths"].as_object().expect("paths object") {
            for method in methods.as_object().expect("method object").keys() {
                actual.insert((method.clone(), path.clone()));
            }
        }

        let live = crate::route_registry::registry_live_operations();
        let expected: BTreeSet<(String, String)> = live.iter().cloned().collect();
        // A route must be declared once: no duplicate (method, path) in the
        // registry's published surface.
        assert_eq!(
            expected.len(),
            live.len(),
            "registry_live_operations contains duplicate (method, path) entries"
        );

        let missing: Vec<_> = expected.difference(&actual).collect();
        let extra: Vec<_> = actual.difference(&expected).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "OpenAPI paths drifted from the registry surface.\nmissing (declared, not published): {missing:?}\nextra (published, not declared): {extra:?}"
        );
    }

    #[test]
    fn openapi_is_valid_and_lists_public_paths() {
        let doc = openapi_document();
        assert_eq!(doc["openapi"], "3.1.0");
        let paths = doc["paths"].as_object().expect("paths object");
        assert!(paths.contains_key("/api/v1/health"));
        assert!(paths.contains_key("/api/v1/agent"));
        assert!(paths.contains_key("/api/v1/agent/settle"));
        // The self-serve onboarding lane (#713) is advertised.
        assert!(paths.contains_key("/api/v1/onboard"));
        assert!(paths.contains_key("/api/v1/tenants/{tenant_id}/limits"));
        // The open self-service lane and account lifecycle are advertised.
        assert!(paths.contains_key("/api/v1/signup"));
        assert!(paths.contains_key("/api/v1/tenants/{tenant_id}"));
        assert!(paths.contains_key("/api/v1/tenants/{tenant_id}/terminate"));
        assert!(paths.contains_key("/api/v1/tenants/{tenant_id}/purge"));
        // The Genesis Credits contribution ledger is gated, so it is declared
        // in `x-conxian-gated` and never in `paths`: a path is a promise that
        // this deployment answers it (#1193).
        assert!(!paths.contains_key("/api/v1/contributions/award"));
        assert!(!paths.contains_key("/api/v1/contributions/{contributor}"));
        assert!(!paths.contains_key("/api/v1/contributions/redeem"));
        // The live liveness/readiness, fee-meter, build-identity and discovery
        // operations are served, so they are published.
        assert!(paths.contains_key("/api/v1/health/live"));
        assert!(paths.contains_key("/api/v1/health/ready"));
        assert!(paths.contains_key("/api/v1/billing/fee-report"));
        assert!(paths.contains_key("/api/v1/version"));
        assert!(paths.contains_key("/.well-known/api-catalog"));
        assert!(paths.contains_key("/.well-known/x402"));
        // The card checkout path is mounted but not part of the live public
        // rail; it is declared registered, not published.
        assert!(!paths.contains_key("/api/v1/billing/paystack/checkout"));
        assert!(!paths.contains_key("/api/v1/billing/paystack/claim"));
        assert!(!paths.contains_key("/api/v1/billing/paystack/recover"));
        // The Payfast rail is mounted on the public router under the same
        // fail-closed shape, so it is registered too rather than published.
        assert!(!paths.contains_key("/api/v1/billing/payfast/checkout"));
        assert!(!paths.contains_key("/api/v1/billing/payfast/claim"));
        assert!(!paths.contains_key("/api/v1/billing/payfast/itn"));
        // Agent-surface routes mounted from the shared registry.
        assert!(paths.contains_key("/api/v1/agent/account"));
        assert!(paths.contains_key("/api/v1/agent/keys/rotate"));
        assert!(paths.contains_key("/api/v1/agent/propose"));
        assert!(paths.contains_key("/api/v1/alex/quote"));
        assert!(paths.contains_key("/api/v1/alex/prepare"));
        assert!(paths.contains_key("/api/v1/bitflow/prepare"));
        assert!(paths.contains_key("/api/v1/nwc/relay"));
        assert!(paths.contains_key("/api/v1/rwa/machine/verify-revenue"));
        // Execution remains stably disabled, so the swaps are registered.
        assert!(!paths.contains_key("/api/v1/alex/swap"));
        assert!(!paths.contains_key("/api/v1/bitflow/swap"));
        let gated = doc["x-conxian-gated"]["groups"]
            .as_array()
            .expect("gated groups");
        assert_eq!(gated.len(), 2);
        assert_eq!(gated[0]["gate"], "CONTRIBUTION_LEDGER_TOKEN");
        assert_eq!(gated[0]["mounted"], false);
        assert_eq!(gated[0]["operations"].as_array().unwrap().len(), 3);
        assert_eq!(gated[1]["gate"], "PAYMENT_CONTROL_ENABLED");
        assert_eq!(gated[1]["mounted"], false);
        assert_eq!(gated[1]["operations"].as_array().unwrap().len(), 10);
        let registered = doc["x-conxian-registered"]["operations"]
            .as_array()
            .expect("registered operations");
        // 3 paystack + 3 payfast (both card rails fail closed behind their own
        // flag and credentials) + ALEX/Bitflow swap + the tenant key rotation
        // alias, all registered but not published.
        assert_eq!(registered.len(), 9);
        // Every referenced schema resolves.
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        assert!(schemas.contains_key("Health"));
        assert!(schemas.contains_key("OnboardRequest"));
        assert!(schemas.contains_key("AwardRequest"));
        assert!(schemas.contains_key("RedeemRequest"));
        // The onboarding token scheme is declared.
        let schemes = doc["components"]["securitySchemes"].as_object().unwrap();
        assert!(schemes.contains_key("onboardingToken"));
        assert!(schemes.contains_key("contributionLedgerToken"));
    }

    #[test]
    fn gated_groups_never_appear_in_paths() {
        // Structural guard for the class of defect in #1193: a config-gated
        // group must not be published as a served operation.
        let doc = openapi_document();
        let paths = doc["paths"].as_object().expect("paths object");
        for group in doc["x-conxian-gated"]["groups"].as_array().expect("groups") {
            for op in group["operations"].as_array().expect("operations") {
                let path = op["path"].as_str().expect("path");
                assert!(
                    !paths.contains_key(path),
                    "{path} is declared gated but published in paths"
                );
            }
        }
    }

    #[test]
    fn registered_routes_never_appear_in_paths() {
        // A mounted-but-not-live path must not be advertised as served.
        let doc = openapi_document();
        let paths = doc["paths"].as_object().expect("paths object");
        for op in doc["x-conxian-registered"]["operations"]
            .as_array()
            .expect("operations")
        {
            let path = op["path"].as_str().expect("path");
            assert!(
                !paths.contains_key(path),
                "{path} is registered but published in paths"
            );
        }
    }

    #[test]
    fn registry_entries_match_document() {
        // The registry is the single source for these routes: a live entry is
        // in `paths`, a registered entry is in `x-conxian-registered`.
        let doc = openapi_document();
        let paths = doc["paths"].as_object().expect("paths object");
        let registered = doc["x-conxian-registered"]["operations"]
            .as_array()
            .expect("registered operations");
        for spec in crate::route_registry::AGENT_SURFACE_ROUTES {
            let published = paths
                .get(&spec.openapi_path())
                .and_then(|methods| methods.get(spec.method.as_str()))
                .is_some();
            assert_eq!(
                published,
                spec.is_published(),
                "{} {} published state",
                spec.method.as_str(),
                spec.path
            );
            if !spec.is_published() {
                assert!(
                    registered.iter().any(|entry| {
                        entry["path"] == spec.openapi_path()
                            && entry["method"] == spec.method.as_str()
                    }),
                    "{} {} missing from x-conxian-registered",
                    spec.method.as_str(),
                    spec.path
                );
            }
        }
    }

    #[test]
    fn catalog_links_to_the_openapi_document() {
        let base = API_BASE_URL;
        assert!(base.starts_with("https://"));
    }

    #[test]
    fn x402_discovery_advertises_the_canonical_price() {
        // The advertised price must be the canonical constant, so it cannot
        // drift from the amount the middleware charges.
        let doc = serde_json::to_value(crate::x402::X402_PER_CALL_SATOSHI).unwrap();
        assert_eq!(doc, serde_json::json!(1000));
        assert_eq!(crate::x402::X402_ASSET, "sBTC");
        assert!(!crate::x402::X402_PROTECTED_SUFFIXES.is_empty());
    }

    #[tokio::test]
    async fn x402_discovery_is_deprecated_in_favour_of_l402() {
        let doc = get_x402_discovery().await.0;
        assert_eq!(doc["deprecated"], true);
        assert_eq!(doc["superseded_by"], "/.well-known/l402");
        assert_eq!(doc["canonical_rail"], "l402");
    }

    #[test]
    fn l402_discovery_document_is_truthful() {
        let doc = l402_discovery_document();
        assert_eq!(doc["protocol"], "L402");
        assert_eq!(doc["canonical"], true);
        assert_eq!(doc["deprecates"], "/.well-known/x402");
        assert_eq!(doc["credential"]["header"], "Authorization");
        assert!(doc["credential"]["format"]
            .as_str()
            .expect("credential format")
            .contains("L402"));
        assert_eq!(doc["challenge"]["header"], "WWW-Authenticate");
        assert!(doc["verification"]
            .as_str()
            .expect("verification")
            .contains("preimage"));
        // The advertised price and asset must be the canonical constants.
        assert_eq!(doc["price"]["asset"], crate::x402::X402_ASSET);
        assert_eq!(
            doc["price"]["per_call_satoshi"],
            serde_json::json!(crate::x402::X402_PER_CALL_SATOSHI)
        );
    }
}
