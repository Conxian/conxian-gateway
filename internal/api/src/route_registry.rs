//! Shared route registry for the agent surface.
//!
//! A route is declared once: the router mounts it from [`RouteSpec::build`] and
//! the OpenAPI document renders it from the same entry. `Availability` keeps
//! the distinction that caused #1193: a mounted operation is not automatically
//! a published promise.

use crate::AppState;
use axum::routing::{get, post, MethodRouter};
use axum::Router;
use serde_json::{json, Value};

/// HTTP method for a registry entry. Kept small on purpose; extend when a
/// registered surface needs it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
        }
    }
}

/// Authentication plane the operation belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthPlane {
    Public,
    ManagedKey,
    Bearer,
}

/// Whether the operation is a live promise, or mounted but not advertised.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    /// Served on every deployment and published in `paths`.
    Live,
    /// Mounted, but not part of the live public rail. The string is the
    /// truthful status shown in `x-conxian-registered`.
    Registered(&'static str),
}

/// One route, shared by the router and the discovery document.
pub struct RouteSpec {
    pub method: HttpMethod,
    pub path: &'static str,
    /// Overrides the path rendered into the OpenAPI document when the route is
    /// not mounted under the `/api/v1` prefix (root-mounted routes such as
    /// `/api/v1/version` and the `.well-known/*` documents). When `None`,
    /// [`RouteSpec::openapi_path`] prepends `/api/v1`.
    pub doc_path: Option<&'static str>,
    pub operation_id: &'static str,
    pub summary: &'static str,
    pub auth: AuthPlane,
    pub availability: Availability,
    /// Builds the method router without state. The caller applies the group's
    /// auth layer and `with_state`, exactly as it did for hand-written routes.
    pub build: fn() -> MethodRouter<AppState>,
    /// Optional hand-authored OpenAPI operation object (the value placed under
    /// the method key). When present it preserves a route's rich schema; when
    /// absent [`RouteSpec::openapi_operation`] emits a minimal generic one.
    pub openapi: Option<fn() -> Value>,
}

impl RouteSpec {
    /// Full public path used by the OpenAPI document.
    pub fn openapi_path(&self) -> String {
        self.doc_path
            .map(str::to_string)
            .unwrap_or_else(|| format!("/api/v1{}", self.path))
    }

    pub fn is_published(&self) -> bool {
        matches!(self.availability, Availability::Live)
    }

    /// Minimal, truthful OpenAPI operation. Request/response bodies are
    /// intentionally generic until the handler schemas are extracted. A route
    /// that declares `openapi` returns that hand-authored operation instead.
    pub fn openapi_operation(&self) -> Value {
        if let Some(build) = self.openapi {
            return build();
        }
        let security = match self.auth {
            AuthPlane::Public => json!([]),
            AuthPlane::ManagedKey => json!([{ "managedKey": [] }]),
            AuthPlane::Bearer => json!([{ "bearerAuth": [] }]),
        };
        let mut operation = json!({
            "operationId": self.operation_id,
            "summary": self.summary,
            "security": security,
            "responses": {
                "200": { "description": "OK." },
                "401": { "description": "Missing or invalid credentials." }
            }
        });
        if self.method == HttpMethod::Post {
            operation["requestBody"] = json!({
                "required": true,
                "content": { "application/json": { "schema": { "type": "object" } } }
            });
            operation["responses"]["400"] = json!({ "description": "Invalid request." });
        }
        operation
    }
}

macro_rules! route {
    ($name:ident, $variant:ident, $verb:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr $(,)?) => {
        pub const $name: RouteSpec = RouteSpec {
            method: HttpMethod::$variant,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<AppState> {
                    $verb($handler)
                }
                build
            },
            openapi: None,
        };
    };
}

/// Like [`get_route!`] but with a hand-authored OpenAPI operation builder that
/// preserves the route's rich schema.
macro_rules! get_route_doc {
    ($name:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr, $openapi:path $(,)?) => {
        pub const $name: RouteSpec = RouteSpec {
            method: HttpMethod::Get,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<AppState> {
                    get($handler)
                }
                build
            },
            openapi: Some($openapi),
        };
    };
}

/// Like [`get_route_doc!`] but for root-mounted routes, where the OpenAPI path
/// is the mount path itself rather than `/api/v1` + path.
macro_rules! get_root_route_doc {
    ($name:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $openapi:path $(,)?) => {
        pub const $name: RouteSpec = RouteSpec {
            method: HttpMethod::Get,
            path: $path,
            doc_path: Some($path),
            operation_id: $op,
            summary: $summary,
            auth: AuthPlane::Public,
            availability: Availability::Live,
            build: {
                fn build() -> MethodRouter<AppState> {
                    get($handler)
                }
                build
            },
            openapi: Some($openapi),
        };
    };
}

/// Like [`get_route_doc!`] but for `POST` operations with a hand-authored
/// OpenAPI operation builder.
macro_rules! post_route_doc {
    ($name:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr, $openapi:path $(,)?) => {
        pub const $name: RouteSpec = RouteSpec {
            method: HttpMethod::Post,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<AppState> {
                    post($handler)
                }
                build
            },
            openapi: Some($openapi),
        };
    };
}

macro_rules! get_route {
    ($name:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr $(,)?) => {
        route!(
            $name,
            Get,
            get,
            $path,
            $handler,
            $op,
            $summary,
            $auth,
            $availability
        );
    };
}

macro_rules! post_route {
    ($name:ident, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr $(,)?) => {
        route!(
            $name,
            Post,
            post,
            $path,
            $handler,
            $op,
            $summary,
            $auth,
            $availability
        );
    };
}

get_route!(
    AGENT_ACCOUNT,
    "/agent/account",
    crate::billing::managed_account_handler,
    "agentAccount",
    "Tenant account, plan and key metadata",
    AuthPlane::ManagedKey,
    Availability::Live,
);

post_route!(
    AGENT_KEYS_ROTATE,
    "/agent/keys/rotate",
    crate::paystack_checkout::rotate_key_handler,
    "agentKeyRotate",
    "Rotate the managed agent key",
    AuthPlane::ManagedKey,
    Availability::Live,
);

post_route!(
    AGENT_PROPOSE,
    "/agent/propose",
    crate::handlers::ingress_iso20022,
    "agentPropose",
    "Submit a settlement proposal (proposal-only; never moves funds)",
    AuthPlane::ManagedKey,
    Availability::Live,
);

post_route!(
    AGENT_NWC_RELAY,
    "/nwc/relay",
    crate::handlers::nwc_relay_settle,
    "agentNwcRelay",
    "Relay an NWC payment and settle",
    AuthPlane::ManagedKey,
    Availability::Live,
);

post_route!(
    AGENT_RWA_VERIFY,
    "/rwa/machine/verify-revenue",
    crate::handlers::verify_machine_rwa_revenue,
    "agentRwaVerifyRevenue",
    "Verify machine RWA revenue",
    AuthPlane::ManagedKey,
    Availability::Live,
);

get_route!(
    ALEX_QUOTE,
    "/alex/quote",
    crate::handlers::get_alex_quote,
    "alexQuote",
    "Quote an ALEX swap",
    AuthPlane::Bearer,
    Availability::Live,
);

post_route!(
    ALEX_PREPARE,
    "/alex/prepare",
    crate::handlers::prepare_alex_swap,
    "alexPrepare",
    "Prepare an unsigned ALEX swap",
    AuthPlane::Bearer,
    Availability::Live,
);

post_route!(
    ALEX_SWAP,
    "/alex/swap",
    crate::handlers::execute_alex_swap,
    "alexSwap",
    "Execute an ALEX swap (execution stably disabled)",
    AuthPlane::Bearer,
    Availability::Registered("execution stably disabled"),
);

post_route!(
    BITFLOW_PREPARE,
    "/bitflow/prepare",
    crate::handlers::prepare_bitflow_swap,
    "bitflowPrepare",
    "Prepare an unsigned Bitflow swap",
    AuthPlane::Bearer,
    Availability::Live,
);

post_route!(
    BITFLOW_SWAP,
    "/bitflow/swap",
    crate::handlers::execute_bitflow_swap,
    "bitflowSwap",
    "Execute a Bitflow swap (execution stably disabled)",
    AuthPlane::Bearer,
    Availability::Registered("execution stably disabled"),
);

// --- Public (unauthenticated) surface -------------------------------------
//
// These routes are declared once and mounted from the registry on the public
// router, and the OpenAPI document renders them from the same entry. Their
// hand-authored operations preserve the rich schemas previously inlined in
// `discovery.rs`.

fn health_openapi() -> Value {
    json!({
        "operationId": "getHealth",
        "summary": "Liveness and identity probe",
        "security": [],
        "responses": {
            "200": {
                "description": "Gateway is up.",
                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Health" } } }
            }
        }
    })
}

fn health_live_openapi() -> Value {
    json!({
        "operationId": "healthLive",
        "summary": "Process liveness only",
        "security": [],
        "responses": { "200": { "description": "The process is running." } }
    })
}

fn health_ready_openapi() -> Value {
    json!({
        "operationId": "healthReady",
        "summary": "Dependency readiness; 503 when a required dependency is down",
        "security": [],
        "responses": {
            "200": { "description": "Every required dependency is ready." },
            "503": { "description": "At least one required dependency is down." }
        }
    })
}

fn chains_rpc_openapi() -> Value {
    json!({
        "operationId": "chainsRpcCatalog",
        "summary": "Verified public RPC directory (public)",
        "description": "One entry per Core chain: a verified public mainnet endpoint, a testnet-only endpoint, or unavailable with a reason. Static; opens no connections and takes no custody.",
        "security": [],
        "responses": { "200": { "description": "RPC directory." } }
    })
}

get_route_doc!(
    HEALTH,
    "/health",
    crate::handlers::get_health,
    "getHealth",
    "Liveness and identity probe",
    AuthPlane::Public,
    Availability::Live,
    health_openapi,
);

get_route_doc!(
    HEALTH_LIVE,
    "/health/live",
    crate::handlers::get_health_live,
    "healthLive",
    "Process liveness only",
    AuthPlane::Public,
    Availability::Live,
    health_live_openapi,
);

get_route_doc!(
    HEALTH_READY,
    "/health/ready",
    crate::handlers::get_health_ready,
    "healthReady",
    "Dependency readiness; 503 when a required dependency is down",
    AuthPlane::Public,
    Availability::Live,
    health_ready_openapi,
);

get_route_doc!(
    CHAINS_RPC,
    "/chains/rpc",
    crate::rpc_catalog::list_rpc_catalog,
    "chainsRpcCatalog",
    "Verified public RPC directory (public)",
    AuthPlane::Public,
    Availability::Live,
    chains_rpc_openapi,
);

// --- Billing (public) surface ---------------------------------------------

fn billing_quote_openapi() -> Value {
    json!({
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
    })
}

fn billing_subscribe_openapi() -> Value {
    json!({
        "operationId": "billingSubscribe",
        "summary": "Create a subscription checkout",
        "responses": {
            "200": { "description": "Checkout session." },
            "402": { "$ref": "#/components/responses/PaymentRequired" }
        }
    })
}

fn billing_verify_openapi() -> Value {
    json!({
        "operationId": "billingVerify",
        "summary": "Verify a billing webhook signature",
        "responses": { "200": { "description": "Verification result." } }
    })
}

post_route_doc!(
    BILLING_QUOTE,
    "/billing/quote",
    crate::billing::quote_handler,
    "billingQuote",
    "Price a subscription plan (USD target + sats quote)",
    AuthPlane::Public,
    Availability::Live,
    billing_quote_openapi,
);

post_route_doc!(
    BILLING_SUBSCRIBE,
    "/billing/subscribe",
    crate::billing::subscribe_handler,
    "billingSubscribe",
    "Create a subscription checkout",
    AuthPlane::Public,
    Availability::Live,
    billing_subscribe_openapi,
);

post_route_doc!(
    BILLING_VERIFY,
    "/billing/verify",
    crate::billing::verify_handler,
    "billingVerify",
    "Verify a billing webhook signature",
    AuthPlane::Public,
    Availability::Live,
    billing_verify_openapi,
);

/// Public, unauthenticated billing operations mounted on the `/api/v1` public
/// router.
pub const PUBLIC_BILLING_ROUTES: &[RouteSpec] = &[BILLING_QUOTE, BILLING_SUBSCRIBE, BILLING_VERIFY];

// --- Bearer private doc surface -------------------------------------------

fn capabilities_openapi() -> Value {
    json!({
        "operationId": "capabilitiesManifest",
        "summary": "Versioned runtime capability manifest",
        "description": "Registered capability/adapter set bound to the Core chain taxonomy version, with per-adapter operation classes (observe/route/prepare/delegated_execute/unavailable). Live health is observed where a chain RPC answers a bounded height probe (qualifies `observe` only); it never asserts production support. Mounted on the bearer-authenticated router.",
        "security": [{ "bearerAuth": [] }],
        "responses": {
            "200": { "description": "Capability manifest." },
            "401": { "description": "Missing or invalid bearer token." }
        }
    })
}

fn chains_list_openapi() -> Value {
    json!({
        "operationId": "chainsList",
        "summary": "List registered chain adapters",
        "description": "Mounted on the bearer-authenticated router.",
        "security": [{ "bearerAuth": [] }],
        "responses": {
            "200": { "description": "Registered adapters." },
            "401": { "description": "Missing or invalid bearer token." }
        }
    })
}

get_route_doc!(
    CAPABILITIES,
    "/capabilities",
    crate::capabilities::get_capabilities,
    "capabilitiesManifest",
    "Versioned runtime capability manifest",
    AuthPlane::Bearer,
    Availability::Live,
    capabilities_openapi,
);

get_route_doc!(
    CHAINS_LIST,
    "/chains/list",
    crate::handlers::list_supported_chains,
    "chainsList",
    "List registered chain adapters",
    AuthPlane::Bearer,
    Availability::Live,
    chains_list_openapi,
);

/// Bearer-authenticated diagnostic operations on the private router.
pub const PRIVATE_DOC_ROUTES: &[RouteSpec] = &[CAPABILITIES, CHAINS_LIST];

// --- Public fee meter surface ---------------------------------------------

fn fee_report_get_openapi() -> Value {
    json!({
        "operationId": "feeReportGet",
        "summary": "Aggregated protocol-fee report",
        "security": [],
        "responses": { "200": { "description": "Aggregated fee records." } }
    })
}

fn fee_report_post_openapi() -> Value {
    json!({
        "operationId": "feeReportSubmit",
        "summary": "Submit a priced fee report after settlement",
        "security": [],
        "requestBody": {
            "required": true,
            "content": { "application/json": { "schema": { "type": "object" } } }
        },
        "responses": { "200": { "description": "Report accepted." } }
    })
}

get_route_doc!(
    FEE_REPORT_GET,
    "/billing/fee-report",
    crate::protocol_fee::get_fee_report_handler,
    "feeReportGet",
    "Aggregated protocol-fee report",
    AuthPlane::Public,
    Availability::Live,
    fee_report_get_openapi,
);

post_route_doc!(
    FEE_REPORT_POST,
    "/billing/fee-report",
    crate::protocol_fee::submit_fee_report_handler,
    "feeReportSubmit",
    "Submit a priced fee report after settlement",
    AuthPlane::Public,
    Availability::Live,
    fee_report_post_openapi,
);

/// Public protocol-fee meter (GET aggregates, POST accepts a report).
pub const PUBLIC_FEE_ROUTES: &[RouteSpec] = &[FEE_REPORT_GET, FEE_REPORT_POST];

// --- Agent core (managed) surface -----------------------------------------

fn agent_root_openapi() -> Value {
    json!({
        "operationId": "agentRoot",
        "summary": "Managed-agent discovery root (the signup-advertised endpoint)",
        "description": "Discovery document for a signed-up tenant. Links the managed sub-resources. Requires a managed key or bearer token.",
        "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
        "responses": {
            "200": { "description": "Discovery document." },
            "401": { "description": "Missing or invalid key." }
        }
    })
}

fn agent_capabilities_openapi() -> Value {
    json!({
        "operationId": "agentCapabilities",
        "summary": "Diagnostic registration manifest",
        "description": "Returns the registered capability/adapter set. This is a diagnostic manifest; it does not assert health or production support.",
        "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
        "responses": { "200": { "description": "Capability manifest." } }
    })
}

fn agent_chains_openapi() -> Value {
    json!({
        "operationId": "agentChains",
        "summary": "List registered chain adapters",
        "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
        "responses": { "200": { "description": "Registered adapters." } }
    })
}

fn agent_settle_openapi() -> Value {
    json!({
        "operationId": "agentSettle",
        "summary": "Settle a job card (machine-to-machine)",
        "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
        "responses": {
            "200": { "description": "Settlement accepted." },
            "402": { "$ref": "#/components/responses/PaymentRequired" },
            "429": { "$ref": "#/components/responses/TooManyRequests" }
        }
    })
}

fn agent_verify_openapi() -> Value {
    json!({
        "operationId": "agentVerify",
        "summary": "Verify an attestation",
        "security": [{ "managedKey": [] }, { "bearerAuth": [] }],
        "responses": { "200": { "description": "Verification result." } }
    })
}

get_route_doc!(
    AGENT_ROOT,
    "/agent",
    crate::capabilities::get_agent_root,
    "agentRoot",
    "Managed-agent discovery root (the signup-advertised endpoint)",
    AuthPlane::ManagedKey,
    Availability::Live,
    agent_root_openapi,
);

get_route_doc!(
    AGENT_CAPABILITIES,
    "/agent/capabilities",
    crate::capabilities::get_capabilities,
    "agentCapabilities",
    "Diagnostic registration manifest",
    AuthPlane::ManagedKey,
    Availability::Live,
    agent_capabilities_openapi,
);

get_route_doc!(
    AGENT_CHAINS,
    "/agent/chains",
    crate::handlers::list_supported_chains,
    "agentChains",
    "List registered chain adapters",
    AuthPlane::ManagedKey,
    Availability::Live,
    agent_chains_openapi,
);

post_route_doc!(
    AGENT_SETTLE,
    "/agent/settle",
    crate::handlers::settle_job_card,
    "agentSettle",
    "Settle a job card (machine-to-machine)",
    AuthPlane::ManagedKey,
    Availability::Live,
    agent_settle_openapi,
);

post_route_doc!(
    AGENT_VERIFY,
    "/agent/verify",
    crate::handlers::verify_attestation,
    "agentVerify",
    "Verify an attestation",
    AuthPlane::ManagedKey,
    Availability::Live,
    agent_verify_openapi,
);

/// Core managed-agent operations mounted on the managed agent router.
pub const AGENT_CORE_ROUTES: &[RouteSpec] = &[
    AGENT_ROOT,
    AGENT_CAPABILITIES,
    AGENT_CHAINS,
    AGENT_SETTLE,
    AGENT_VERIFY,
];

/// Public, unauthenticated routes mounted on the `/api/v1` public router.
pub const PUBLIC_ROUTES: &[RouteSpec] = &[HEALTH, HEALTH_LIVE, HEALTH_READY, CHAINS_RPC];

/// Routes mounted on the managed agent router (`/api/v1/agent/*`).
pub const MANAGED_AGENT_ROUTES: &[RouteSpec] = &[
    AGENT_ACCOUNT,
    AGENT_KEYS_ROTATE,
    AGENT_PROPOSE,
    AGENT_NWC_RELAY,
    AGENT_RWA_VERIFY,
];

/// Routes mounted on the ALEX venue router.
pub const ALEX_ROUTES: &[RouteSpec] = &[ALEX_QUOTE, ALEX_PREPARE, ALEX_SWAP];

/// Routes mounted on the Bitflow venue router.
pub const BITFLOW_ROUTES: &[RouteSpec] = &[BITFLOW_PREPARE, BITFLOW_SWAP];

/// Every route in this registry, for documentation and tests.
pub const AGENT_SURFACE_ROUTES: &[RouteSpec] = &[
    AGENT_ACCOUNT,
    AGENT_KEYS_ROTATE,
    AGENT_PROPOSE,
    AGENT_NWC_RELAY,
    AGENT_RWA_VERIFY,
    ALEX_QUOTE,
    ALEX_PREPARE,
    ALEX_SWAP,
    BITFLOW_PREPARE,
    BITFLOW_SWAP,
];

// --- Root-mounted surface --------------------------------------------------
//
// Version and the `.well-known/*` discovery documents are mounted on the root
// router, so their OpenAPI paths are the mount paths themselves rather than
// `/api/v1` + path (`doc_path` carries the override).

fn version_openapi() -> Value {
    json!({
        "operationId": "getVersion",
        "summary": "Build identity (version, commit, built_at, dirty)",
        "security": [],
        "responses": { "200": { "description": "Build identity." } }
    })
}

fn api_catalog_openapi() -> Value {
    json!({
        "operationId": "apiCatalog",
        "summary": "RFC 9727 API catalog linkset",
        "security": [],
        "responses": { "200": { "description": "Linkset describing the gateway API." } }
    })
}

fn x402_discovery_openapi() -> Value {
    json!({
        "operationId": "x402Discovery",
        "summary": "x402 payment discovery for protected operations",
        "security": [],
        "responses": { "200": { "description": "Payable resources and price." } }
    })
}

fn l402_discovery_openapi() -> Value {
    json!({
        "operationId": "l402Discovery",
        "summary": "Lightning L402 discovery document",
        "security": [],
        "responses": { "200": { "description": "L402 challenge, credential and price." } }
    })
}

get_root_route_doc!(
    VERSION,
    "/api/v1/version",
    crate::handlers::get_version,
    "getVersion",
    "Build identity (version, commit, built_at, dirty)",
    version_openapi,
);

get_root_route_doc!(
    API_CATALOG,
    "/.well-known/api-catalog",
    crate::discovery::get_api_catalog,
    "apiCatalog",
    "RFC 9727 API catalog linkset",
    api_catalog_openapi,
);

get_root_route_doc!(
    X402_DISCOVERY,
    "/.well-known/x402",
    crate::discovery::get_x402_discovery,
    "x402Discovery",
    "x402 payment discovery for protected operations",
    x402_discovery_openapi,
);

get_root_route_doc!(
    L402_DISCOVERY,
    "/.well-known/l402",
    crate::discovery::get_l402_discovery,
    "l402Discovery",
    "Lightning L402 discovery document",
    l402_discovery_openapi,
);

/// Root-mounted routes (version + `.well-known/*` discovery documents).
pub const ROOT_ROUTES: &[RouteSpec] = &[VERSION, API_CATALOG, X402_DISCOVERY, L402_DISCOVERY];

/// Mount every spec on a router. The caller keeps the group's auth layer.
pub fn mount_all(mut router: Router<AppState>, specs: &[RouteSpec]) -> Router<AppState> {
    for spec in specs {
        router = router.route(spec.path, (spec.build)());
    }
    router
}

/// Add the registry to the OpenAPI document: live operations into `paths`,
/// registered ones into `x-conxian-registered` with their real status.
pub fn extend_openapi(doc: &mut Value) {
    for spec in AGENT_SURFACE_ROUTES
        .iter()
        .chain(PUBLIC_ROUTES.iter())
        .chain(PUBLIC_BILLING_ROUTES.iter())
        .chain(PRIVATE_DOC_ROUTES.iter())
        .chain(PUBLIC_FEE_ROUTES.iter())
        .chain(AGENT_CORE_ROUTES.iter())
        .chain(ROOT_ROUTES.iter())
    {
        match spec.availability {
            Availability::Live => {
                doc["paths"][spec.openapi_path()][spec.method.as_str()] = spec.openapi_operation();
            }
            Availability::Registered(status) => {
                let entry = json!({
                    "method": spec.method.as_str(),
                    "path": spec.openapi_path(),
                    "operationId": spec.operation_id,
                    "status": status,
                });
                doc["x-conxian-registered"]["operations"]
                    .as_array_mut()
                    .expect("x-conxian-registered.operations")
                    .push(entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_entries_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for spec in AGENT_SURFACE_ROUTES {
            assert!(!spec.path.is_empty());
            assert!(!spec.operation_id.is_empty());
            assert!(!spec.summary.is_empty());
            assert!(
                seen.insert((spec.method.as_str(), spec.path)),
                "duplicate route {} {}",
                spec.method.as_str(),
                spec.path
            );
        }
    }

    #[test]
    fn registry_groups_mount_without_conflicts() {
        let _ = mount_all(Router::new(), MANAGED_AGENT_ROUTES);
        let _ = mount_all(Router::new(), ALEX_ROUTES);
        let _ = mount_all(Router::new(), BITFLOW_ROUTES);
    }

    #[test]
    fn only_live_entries_are_published() {
        let mut doc = json!({ "paths": {}, "x-conxian-registered": { "operations": [] } });
        extend_openapi(&mut doc);
        let paths = doc["paths"].as_object().unwrap();
        let registered = doc["x-conxian-registered"]["operations"]
            .as_array()
            .unwrap();
        for spec in AGENT_SURFACE_ROUTES {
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
}
