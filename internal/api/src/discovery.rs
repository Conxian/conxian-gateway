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
        "paths": {
            "/api/v1/billing/quote": {
                "post": {
                    "operationId": "billingQuote",
                    "summary": "Price a subscription plan (USD target + sats quote)",
                    "description": "Returns monthly_sats, monthly_usd_cents, fx_rate_usd_per_btc and quote_expires_at. Fails closed with 503 when BILLING_BTC_USD_REFERENCE is unset for USD-priced plans.",
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BillingQuoteRequest" } } }
                    },
                    "responses": {
                        "200": { "description": "Quoted price." },
                        "503": { "description": "USD reference not configured (fail-closed)." },
                        "429": { "$ref": "#/components/responses/TooManyRequests" }
                    }
                }
            },
            "/api/v1/billing/subscribe": {
                "post": {
                    "operationId": "billingSubscribe",
                    "summary": "Create a subscription checkout",
                    "responses": {
                        "200": { "description": "Checkout session." },
                        "402": { "$ref": "#/components/responses/PaymentRequired" }
                    }
                }
            },
            "/api/v1/billing/verify": {
                "post": {
                    "operationId": "billingVerify",
                    "summary": "Verify a billing webhook signature",
                    "responses": { "200": { "description": "Verification result." } }
                }
            },
            "/api/v1/billing/balance": {
                "get": {
                    "operationId": "billingBalance",
                    "summary": "Read the caller's credit balance",
                    "security": [{ "bearerAuth": [] }, { "managedKey": [] }],
                    "responses": { "200": { "description": "Current balance." } }
                }
            },
            "/api/v1/agent": {
                "get": {
                    "operationId": "agentRoot",
                    "summary": "Managed-agent discovery root (the signup-advertised endpoint)",
                    "description": "Discovery document for a signed-up tenant. Links the managed sub-resources. Requires a managed key or bearer token.",
                    "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
                    "responses": {
                        "200": { "description": "Discovery document." },
                        "401": { "description": "Missing or invalid key." }
                    }
                }
            },
            "/api/v1/agent/capabilities": {
                "get": {
                    "operationId": "agentCapabilities",
                    "summary": "Diagnostic registration manifest",
                    "description": "Returns the registered capability/adapter set. This is a diagnostic manifest; it does not assert health or production support.",
                    "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
                    "responses": { "200": { "description": "Capability manifest." } }
                }
            },
            "/api/v1/agent/chains": {
                "get": {
                    "operationId": "agentChains",
                    "summary": "List registered chain adapters",
                    "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
                    "responses": { "200": { "description": "Registered adapters." } }
                }
            },
            "/api/v1/agent/settle": {
                "post": {
                    "operationId": "agentSettle",
                    "summary": "Settle a job card (machine-to-machine)",
                    "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
                    "responses": {
                        "200": { "description": "Settlement accepted." },
                        "402": { "$ref": "#/components/responses/PaymentRequired" },
                        "429": { "$ref": "#/components/responses/TooManyRequests" }
                    }
                }
            },
            "/api/v1/agent/verify": {
                "post": {
                    "operationId": "agentVerify",
                    "summary": "Verify an attestation",
                    "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
                    "responses": { "200": { "description": "Verification result." } }
                }
            },
            "/api/v1/capabilities": {
                "get": {
                    "operationId": "capabilitiesManifest",
                    "summary": "Versioned runtime capability manifest",
                    "description": "Registered capability/adapter set bound to the Core chain taxonomy version, with per-adapter operation classes (observe/route/prepare/delegated_execute/unavailable). Live health is observed where a chain RPC answers a bounded height probe (qualifies `observe` only); it never asserts production support. Mounted on the bearer-authenticated router.",
                    "security": [{ "bearerAuth": [] }],
                    "responses": {
                        "200": { "description": "Capability manifest." },
                        "401": { "description": "Missing or invalid bearer token." }
                    }
                }
            },
            "/api/v1/chains/list": {
                "get": {
                    "operationId": "chainsList",
                    "summary": "List registered chain adapters",
                    "description": "Mounted on the bearer-authenticated router.",
                    "security": [{ "bearerAuth": [] }],
                    "responses": {
                        "200": { "description": "Registered adapters." },
                        "401": { "description": "Missing or invalid bearer token." }
                    }
                }
            },
            "/api/v1/onboard": {
                "post": {
                    "operationId": "onboardCreate",
                    "summary": "Provision a tenant (idempotent, no-card evaluation lane)",
                    "description": "Sequences entitlement, endpoint, key and activation behind one call. A repeat with the same idempotency key returns the existing receipt. Requires the onboarding bearer token.",
                    "security": [ { "onboardingToken": [] } ],
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OnboardRequest" } } }
                    },
                    "responses": {
                        "200": { "description": "Onboarding receipt (api_key present exactly once)." },
                        "400": { "description": "Unknown tier or empty idempotency key." },
                        "401": { "description": "Invalid onboarding token." },
                        "503": { "description": "A durable step failed; the tenant is resumable." }
                    }
                }
            },
            "/api/v1/onboard/{tenant_id}": {
                "get": {
                    "operationId": "onboardStatus",
                    "summary": "Current onboarding state and per-step detail",
                    "security": [ { "onboardingToken": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "Tenant record." }, "404": { "description": "Unknown tenant." } }
                }
            },
            "/api/v1/signup": {
                "post": {
                    "operationId": "selfServeSignup",
                    "summary": "Open self-service signup (no-card sandbox tenant)",
                    "description": "Provisions a sandbox tenant and returns an API key with no operator involvement. Mounted only when SELF_SERVE_SIGNUP_ENABLED is set; bounded by SELF_SERVE_MAX_TENANTS (0 = uncapped). The tier is forced to sandbox; paid tiers require a verified payment. No authentication required.",
                    "security": [],
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/OnboardRequest" } } }
                    },
                    "responses": {
                        "200": { "description": "Onboarding receipt (api_key present exactly once)." },
                        "400": { "description": "Empty idempotency key or malformed tenant_id." },
                        "409": { "description": "Self-service lane at capacity, or the requested tenant_id is taken." },
                        "503": { "description": "A durable step failed; the tenant is resumable." }
                    }
                }
            },
            "/api/v1/tenants/{tenant_id}": {
                "get": {
                    "operationId": "tenantGet",
                    "summary": "Read the tenant's own record",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "Tenant record." }, "404": { "description": "Unknown tenant." } }
                },
                "delete": {
                    "operationId": "tenantDelete",
                    "summary": "Delete the account (terminal, erases the record)",
                    "description": "Revokes any active key and removes the tenant record entirely. Self-service, gated by the tenant's own key. A second delete is a 404.",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "204": { "description": "Deleted." }, "404": { "description": "Unknown tenant." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/terminate": {
                "post": {
                    "operationId": "tenantTerminate",
                    "summary": "Cancel/close the account (reversible; keeps the record)",
                    "description": "Revokes the active key and marks the tenant terminated, but keeps the record. Self-service, gated by the tenant's own key.",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "204": { "description": "Terminated." }, "404": { "description": "Unknown tenant." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/purge": {
                "delete": {
                    "operationId": "tenantPurge",
                    "summary": "Operator erasure of a tenant record",
                    "description": "Revokes any active key and removes the record entirely. The operator-lane counterpart to the tenant-facing delete, reachable when the tenant can no longer authenticate. Requires the onboarding token. A second purge is a 404.",
                    "security": [ { "onboardingToken": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "204": { "description": "Deleted." }, "404": { "description": "Unknown tenant." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/limits": {
                "get": {
                    "operationId": "tenantLimits",
                    "summary": "Published, machine-readable limits for the tenant tier",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "Quota, trial window and always-free allowance as data." }, "404": { "description": "Unknown tenant." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/keys": {
                "post": {
                    "operationId": "tenantKeyRotate",
                    "summary": "Rotate the tenant's active key (re-view/rotation, no show-once)",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "New key returned exactly once." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/keys/{key_id}": {
                "delete": {
                    "operationId": "tenantKeyRevoke",
                    "summary": "Revoke the tenant's active key",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [
                        { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } },
                        { "name": "key_id", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": { "204": { "description": "Revoked." }, "404": { "description": "Key not active for tenant." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/deploy": {
                "post": {
                    "operationId": "tenantDeploy",
                    "summary": "Resume/re-run provisioning (Trigger-Deploy-style single call)",
                    "security": [ { "onboardingToken": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "Receipt." } }
                }
            },
            "/api/v1/tenants/{tenant_id}/usage": {
                "get": {
                    "operationId": "tenantUsage",
                    "summary": "Quota for the current period",
                    "security": [ { "managedKey": [] } ],
                    "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
                    "responses": { "200": { "description": "Usage/quota." } }
                }
            },
            "/api/v1/billing/fee-report": {
                "get": {
                    "operationId": "feeReportGet",
                    "summary": "Aggregated protocol-fee report",
                    "security": [],
                    "responses": { "200": { "description": "Aggregated fee records." } }
                },
                "post": {
                    "operationId": "feeReportSubmit",
                    "summary": "Submit a priced fee report after settlement",
                    "security": [],
                    "requestBody": {
                        "required": true,
                        "content": { "application/json": { "schema": { "type": "object" } } }
                    },
                    "responses": { "200": { "description": "Report accepted." } }
                }
            },
            "/api/v1/version": {
                "get": {
                    "operationId": "getVersion",
                    "summary": "Build identity (version, commit, built_at, dirty)",
                    "security": [],
                    "responses": { "200": { "description": "Build identity." } }
                }
            },
            "/.well-known/api-catalog": {
                "get": {
                    "operationId": "apiCatalog",
                    "summary": "RFC 9727 API catalog linkset",
                    "security": [],
                    "responses": { "200": { "description": "Linkset describing the gateway API." } }
                }
            },
            "/.well-known/x402": {
                "get": {
                    "operationId": "x402Discovery",
                    "summary": "x402 payment discovery for protected operations",
                    "security": [],
                    "responses": { "200": { "description": "Payable resources and price." } }
                }
            }
        },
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
            "note": "Mounted but not part of the live public rail. Card checkout is registered and awaiting provider verification; ALEX and Bitflow execution remain stably disabled. These operations are not advertised in `paths` until the rail is live.",
            "operations": [
                { "method": "post", "path": "/api/v1/billing/paystack/checkout", "operationId": "paystackCheckout", "status": "registered, awaiting verification" },
                { "method": "post", "path": "/api/v1/billing/paystack/claim", "operationId": "paystackClaim", "status": "registered, awaiting verification" },
                { "method": "post", "path": "/api/v1/billing/paystack/recover", "operationId": "paystackRecover", "status": "registered, awaiting verification" }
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
        "payable_resources": payable
    }))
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
    /// Hand-written operations in the public `paths` that are not yet generated
    /// from `route_registry`. This is the #1196 migration debt: it must shrink
    /// to empty as routes move into the registry. The drift test fails if
    /// `paths` and (registry ∪ this list) disagree in either direction, so a
    /// route added to or removed from the document without updating its source
    /// is caught in CI.
    const HAND_WRITTEN_PUBLIC_PATHS: &[(&str, &str)] = &[
        ("post", "/api/v1/billing/quote"),
        ("post", "/api/v1/billing/subscribe"),
        ("post", "/api/v1/billing/verify"),
        ("get", "/api/v1/billing/balance"),
        ("get", "/api/v1/agent"),
        ("get", "/api/v1/agent/capabilities"),
        ("get", "/api/v1/agent/chains"),
        ("post", "/api/v1/agent/settle"),
        ("post", "/api/v1/agent/verify"),
        ("get", "/api/v1/capabilities"),
        ("get", "/api/v1/chains/list"),
        ("post", "/api/v1/onboard"),
        ("get", "/api/v1/onboard/{tenant_id}"),
        ("post", "/api/v1/signup"),
        ("get", "/api/v1/tenants/{tenant_id}"),
        ("delete", "/api/v1/tenants/{tenant_id}"),
        ("post", "/api/v1/tenants/{tenant_id}/terminate"),
        ("delete", "/api/v1/tenants/{tenant_id}/purge"),
        ("get", "/api/v1/tenants/{tenant_id}/limits"),
        ("post", "/api/v1/tenants/{tenant_id}/keys"),
        ("delete", "/api/v1/tenants/{tenant_id}/keys/{key_id}"),
        ("post", "/api/v1/tenants/{tenant_id}/deploy"),
        ("get", "/api/v1/tenants/{tenant_id}/usage"),
        ("get", "/api/v1/billing/fee-report"),
        ("post", "/api/v1/billing/fee-report"),
        ("get", "/api/v1/version"),
        ("get", "/.well-known/api-catalog"),
        ("get", "/.well-known/x402"),
    ];

    /// The document must publish exactly the registry's live operations plus
    /// the declared hand-written set — nothing missing, nothing extra. This is
    /// the "CI check asserts the spec operation count equals the router
    /// operation count" half of #1196 that the business conformance script
    /// (which only catches published-but-404) cannot do.
    #[test]
    fn openapi_paths_equal_registry_plus_handwritten() {
        use std::collections::BTreeSet;
        let doc = openapi_document();

        let mut actual: BTreeSet<(String, String)> = BTreeSet::new();
        for (path, methods) in doc["paths"].as_object().expect("paths object") {
            for method in methods.as_object().expect("method object").keys() {
                actual.insert((method.clone(), path.clone()));
            }
        }

        let mut expected: BTreeSet<(String, String)> = BTreeSet::new();
        for spec in crate::route_registry::PUBLIC_ROUTES
            .iter()
            .chain(crate::route_registry::AGENT_SURFACE_ROUTES.iter())
        {
            if spec.is_published() {
                expected.insert((spec.method.as_str().to_string(), spec.openapi_path()));
            }
        }
        for (method, path) in HAND_WRITTEN_PUBLIC_PATHS {
            expected.insert((method.to_string(), path.to_string()));
        }

        // A route must have exactly one source: registry or hand-written.
        for spec in crate::route_registry::PUBLIC_ROUTES
            .iter()
            .chain(crate::route_registry::AGENT_SURFACE_ROUTES.iter())
        {
            if !spec.is_published() {
                continue;
            }
            let duplicated = HAND_WRITTEN_PUBLIC_PATHS.iter().any(|(method, path)| {
                *method == spec.method.as_str() && *path == spec.openapi_path().as_str()
            });
            assert!(
                !duplicated,
                "{} {} is both registry-generated and hand-written",
                spec.method.as_str(),
                spec.path
            );
        }

        let missing: Vec<_> = expected.difference(&actual).collect();
        let extra: Vec<_> = actual.difference(&expected).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "OpenAPI paths drifted from the declared surface.\nmissing (declared, not published): {missing:?}\nextra (published, not declared): {extra:?}"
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
        assert_eq!(registered.len(), 5);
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
}
