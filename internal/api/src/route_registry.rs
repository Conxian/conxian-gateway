//! Shared route registry for the agent surface.
//!
//! A route is declared once: the router mounts it from [`RouteSpec::build`] and
//! the OpenAPI document renders it from the same entry. `Availability` keeps
//! the distinction that caused #1193: a mounted operation is not automatically
//! a published promise.

use crate::AppState;
use axum::routing::{delete, get, post, MethodRouter};
use axum::Router;
use serde_json::{json, Value};

/// HTTP method for a registry entry. Kept small on purpose; extend when a
/// registered surface needs it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpMethod {
    Get,
    Post,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Delete => "delete",
        }
    }
}

/// Authentication plane the operation belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthPlane {
    Public,
    ManagedKey,
    Bearer,
    OnboardingToken,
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
///
/// `S` is the router state the handler is built for. It defaults to
/// [`AppState`] so existing specs (and the `route!` macros) keep their plain
/// `RouteSpec` spelling; groups mounted against another state use
/// `RouteSpec<ThatState>`.
pub struct RouteSpec<S = AppState> {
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
    pub build: fn() -> MethodRouter<S>,
    /// Optional hand-authored OpenAPI operation object (the value placed under
    /// the method key). When present it preserves a route's rich schema; when
    /// absent [`RouteSpec::openapi_operation`] emits a minimal generic one.
    pub openapi: Option<fn() -> Value>,
}

impl<S> RouteSpec<S> {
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
            AuthPlane::OnboardingToken => json!([{ "onboardingToken": [] }]),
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

/// Like [`get_route_doc!`] but for a group mounted against a state other than
/// [`AppState`]; the leading `$state:ty` selects the `RouteSpec<S>` type.
macro_rules! get_for_doc {
    ($name:ident, $state:ty, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr, $openapi:path $(,)?) => {
        pub const $name: RouteSpec<$state> = RouteSpec {
            method: HttpMethod::Get,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<$state> {
                    get($handler)
                }
                build
            },
            openapi: Some($openapi),
        };
    };
}

/// Like [`post_route_doc!`] but for a group mounted against a state other than
/// [`AppState`]; the leading `$state:ty` selects the `RouteSpec<S>` type.
macro_rules! post_for_doc {
    ($name:ident, $state:ty, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr, $openapi:path $(,)?) => {
        pub const $name: RouteSpec<$state> = RouteSpec {
            method: HttpMethod::Post,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<$state> {
                    post($handler)
                }
                build
            },
            openapi: Some($openapi),
        };
    };
}

/// Like [`get_for_doc!`] but for `DELETE` operations.
macro_rules! delete_for_doc {
    ($name:ident, $state:ty, $path:literal, $handler:path, $op:literal, $summary:literal, $auth:expr, $availability:expr, $openapi:path $(,)?) => {
        pub const $name: RouteSpec<$state> = RouteSpec {
            method: HttpMethod::Delete,
            path: $path,
            doc_path: None,
            operation_id: $op,
            summary: $summary,
            auth: $auth,
            availability: $availability,
            build: {
                fn build() -> MethodRouter<$state> {
                    delete($handler)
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

// --- x402 facilitator (public, non-custodial) ------------------------------

fn facilitator_supported_openapi() -> Value {
    json!({
        "operationId": "facilitatorSupported",
        "summary": "List the x402 payment kinds this gateway can verify and settle",
        "description": "Returns every (scheme, network) pair the facilitator implements. Today that is l402 on lightning only; no EVM rail is advertised because none is implemented.",
        "responses": { "200": { "description": "Supported kinds." } }
    })
}

fn facilitator_verify_openapi() -> Value {
    json!({
        "operationId": "facilitatorVerify",
        "summary": "Verify an x402 payment proof without settling it",
        "description": "Validates the scheme, network, resource binding, macaroon signature, preimage and expiry caveat. Returns isValid=false with a reason; it never guesses. No funds are held or moved.",
        "requestBody": {
            "required": true,
            "content": { "application/json": { "schema": { "type": "object" } } }
        },
        "responses": {
            "200": { "description": "Verification result (isValid plus invalidReason)." },
            "422": { "description": "Malformed request body." }
        }
    })
}

fn facilitator_settle_openapi() -> Value {
    json!({
        "operationId": "facilitatorSettle",
        "summary": "Settle an x402 payment proof, exactly once",
        "description": "Verifies the proof, then claims the committed payment hash so a replay cannot settle twice. Returns success=false with errorReason=duplicate_settlement on a replay. Non-custodial: transaction is the payment hash, not a transfer.",
        "requestBody": {
            "required": true,
            "content": { "application/json": { "schema": { "type": "object" } } }
        },
        "responses": {
            "200": { "description": "Settled; transaction is the committed payment hash." },
            "422": { "description": "Verification failed; see errorReason." }
        }
    })
}

get_route_doc!(
    FACILITATOR_SUPPORTED,
    "/facilitator/supported",
    crate::facilitator::supported_handler,
    "facilitatorSupported",
    "x402 payment kinds the gateway can verify and settle (public)",
    AuthPlane::Public,
    Availability::Live,
    facilitator_supported_openapi,
);

post_route_doc!(
    FACILITATOR_VERIFY,
    "/facilitator/verify",
    crate::facilitator::verify_handler,
    "facilitatorVerify",
    "Verify an x402 payment proof (public, non-custodial)",
    AuthPlane::Public,
    Availability::Live,
    facilitator_verify_openapi,
);

post_route_doc!(
    FACILITATOR_SETTLE,
    "/facilitator/settle",
    crate::facilitator::settle_handler,
    "facilitatorSettle",
    "Settle an x402 payment proof exactly once (public, non-custodial)",
    AuthPlane::Public,
    Availability::Live,
    facilitator_settle_openapi,
);

pub const FACILITATOR_ROUTES: &[RouteSpec] = &[
    FACILITATOR_SUPPORTED,
    FACILITATOR_VERIFY,
    FACILITATOR_SETTLE,
];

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

// --- Self-serve onboarding surface ----------------------------------------
//
// The onboarding/tenants handlers live on `crate::onboarding::OnboardingApi`,
// not `AppState`, so their specs are `RouteSpec<OnboardingApi>` and their
// operations are rendered from the registry exactly like the AppState groups.
// The `x-conxian-registered` alias (`/keys/rotate`) is mounted but not
// published: it duplicates the destructive `/keys` operation.

fn onboard_create_openapi() -> Value {
    json!({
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
    })
}

fn onboard_status_openapi() -> Value {
    json!({
        "operationId": "onboardStatus",
        "summary": "Current onboarding state and per-step detail",
        "security": [ { "onboardingToken": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "Tenant record." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_deploy_openapi() -> Value {
    json!({
        "operationId": "tenantDeploy",
        "summary": "Resume/re-run provisioning (Trigger-Deploy-style single call)",
        "security": [ { "onboardingToken": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "Receipt." } }
    })
}

fn tenant_purge_openapi() -> Value {
    json!({
        "operationId": "tenantPurge",
        "summary": "Operator erasure of a tenant record",
        "description": "Revokes any active key and removes the record entirely. The operator-lane counterpart to the tenant-facing delete, reachable when the tenant can no longer authenticate. Requires the onboarding token. A second purge is a 404.",
        "security": [ { "onboardingToken": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "204": { "description": "Deleted." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_limits_openapi() -> Value {
    json!({
        "operationId": "tenantLimits",
        "summary": "Published, machine-readable limits for the tenant tier",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "Quota, trial window and always-free allowance as data." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_usage_openapi() -> Value {
    json!({
        "operationId": "tenantUsage",
        "summary": "Quota for the current period",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "Usage/quota." } }
    })
}

fn tenant_get_openapi() -> Value {
    json!({
        "operationId": "tenantGet",
        "summary": "Read the tenant's own record",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "Tenant record." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_delete_openapi() -> Value {
    json!({
        "operationId": "tenantDelete",
        "summary": "Delete the account (terminal, erases the record)",
        "description": "Revokes any active key and removes the tenant record entirely. Self-service, gated by the tenant's own key. A second delete is a 404.",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "204": { "description": "Deleted." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_terminate_openapi() -> Value {
    json!({
        "operationId": "tenantTerminate",
        "summary": "Cancel/close the account (reversible; keeps the record)",
        "description": "Revokes the active key and marks the tenant terminated, but keeps the record. Self-service, gated by the tenant's own key.",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "204": { "description": "Terminated." }, "404": { "description": "Unknown tenant." } }
    })
}

fn tenant_key_rotate_openapi() -> Value {
    json!({
        "operationId": "tenantKeyRotate",
        "summary": "Rotate the tenant's active key (re-view/rotation, no show-once)",
        "security": [ { "managedKey": [] } ],
        "parameters": [ { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } } ],
        "responses": { "200": { "description": "New key returned exactly once." } }
    })
}

fn tenant_key_revoke_openapi() -> Value {
    json!({
        "operationId": "tenantKeyRevoke",
        "summary": "Revoke the tenant's active key",
        "security": [ { "managedKey": [] } ],
        "parameters": [
            { "name": "tenant_id", "in": "path", "required": true, "schema": { "type": "string" } },
            { "name": "key_id", "in": "path", "required": true, "schema": { "type": "string" } }
        ],
        "responses": { "204": { "description": "Revoked." }, "404": { "description": "Key not active for tenant." } }
    })
}

fn self_serve_signup_openapi() -> Value {
    json!({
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
    })
}

type OnboardingSpec = RouteSpec<crate::onboarding::OnboardingApi>;

post_for_doc!(
    ONBOARD_CREATE,
    crate::onboarding::OnboardingApi,
    "/onboard",
    crate::onboarding::post_onboard,
    "onboardCreate",
    "Provision a tenant (idempotent, no-card evaluation lane)",
    AuthPlane::OnboardingToken,
    Availability::Live,
    onboard_create_openapi,
);

get_for_doc!(
    ONBOARD_STATUS,
    crate::onboarding::OnboardingApi,
    "/onboard/{tenant_id}",
    crate::onboarding::get_onboard,
    "onboardStatus",
    "Current onboarding state and per-step detail",
    AuthPlane::OnboardingToken,
    Availability::Live,
    onboard_status_openapi,
);

post_for_doc!(
    TENANT_DEPLOY,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/deploy",
    crate::onboarding::post_deploy,
    "tenantDeploy",
    "Resume/re-run provisioning (Trigger-Deploy-style single call)",
    AuthPlane::OnboardingToken,
    Availability::Live,
    tenant_deploy_openapi,
);

delete_for_doc!(
    TENANT_PURGE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/purge",
    crate::onboarding::purge_tenant,
    "tenantPurge",
    "Operator erasure of a tenant record",
    AuthPlane::OnboardingToken,
    Availability::Live,
    tenant_purge_openapi,
);

get_for_doc!(
    TENANT_LIMITS,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/limits",
    crate::onboarding::get_limits,
    "tenantLimits",
    "Published, machine-readable limits for the tenant tier",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_limits_openapi,
);

get_for_doc!(
    TENANT_USAGE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/usage",
    crate::onboarding::get_usage,
    "tenantUsage",
    "Quota for the current period",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_usage_openapi,
);

get_for_doc!(
    TENANT_GET,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}",
    crate::onboarding::get_tenant,
    "tenantGet",
    "Read the tenant's own record",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_get_openapi,
);

delete_for_doc!(
    TENANT_DELETE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}",
    crate::onboarding::delete_tenant,
    "tenantDelete",
    "Delete the account (terminal, erases the record)",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_delete_openapi,
);

post_for_doc!(
    TENANT_TERMINATE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/terminate",
    crate::onboarding::terminate_tenant,
    "tenantTerminate",
    "Cancel/close the account (reversible; keeps the record)",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_terminate_openapi,
);

post_for_doc!(
    TENANT_KEYS_ROTATE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/keys",
    crate::onboarding::rotate_key,
    "tenantKeyRotate",
    "Rotate the tenant's active key (re-view/rotation, no show-once)",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_key_rotate_openapi,
);

delete_for_doc!(
    TENANT_KEY_REVOKE,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/keys/{key_id}",
    crate::onboarding::revoke_key,
    "tenantKeyRevoke",
    "Revoke the tenant's active key",
    AuthPlane::ManagedKey,
    Availability::Live,
    tenant_key_revoke_openapi,
);

post_for_doc!(
    TENANT_KEYS_ROTATE_ALIAS,
    crate::onboarding::OnboardingApi,
    "/tenants/{tenant_id}/keys/rotate",
    crate::onboarding::rotate_key,
    "tenantKeyRotate",
    "Rotate the tenant's active key (re-view/rotation, no show-once)",
    AuthPlane::ManagedKey,
    Availability::Registered("alias of /tenants/{tenant_id}/keys"),
    tenant_key_rotate_openapi,
);

post_for_doc!(
    SIGNUP,
    crate::onboarding::OnboardingApi,
    "/signup",
    crate::onboarding::post_signup,
    "selfServeSignup",
    "Open self-service signup (no-card sandbox tenant)",
    AuthPlane::Public,
    Availability::Live,
    self_serve_signup_openapi,
);

/// Operator-lane provisioning, gated by the no-card onboarding token.
pub const ONBOARDING_OPERATOR_ROUTES: &[OnboardingSpec] =
    &[ONBOARD_CREATE, ONBOARD_STATUS, TENANT_DEPLOY, TENANT_PURGE];

/// Tenant self-service, gated by the managed tenant key.
pub const ONBOARDING_TENANT_ROUTES: &[OnboardingSpec] = &[
    TENANT_LIMITS,
    TENANT_USAGE,
    TENANT_GET,
    TENANT_DELETE,
    TENANT_TERMINATE,
    TENANT_KEYS_ROTATE,
    TENANT_KEY_REVOKE,
    TENANT_KEYS_ROTATE_ALIAS,
];

/// Open, no-token self-service signup (mounted only when enabled).
pub const ONBOARDING_SELF_SERVE_ROUTES: &[OnboardingSpec] = &[SIGNUP];

fn billing_balance_openapi() -> Value {
    json!({
        "operationId": "billingBalance",
        "summary": "Read the caller's credit balance",
        "security": [{ "bearerAuth": [] }, { "managedKey": [] }],
        "responses": { "200": { "description": "Current balance." } }
    })
}

get_route_doc!(
    BILLING_BALANCE,
    "/billing/balance",
    crate::billing::balance_handler,
    "billingBalance",
    "Read the caller's credit balance",
    AuthPlane::ManagedKey,
    Availability::Live,
    billing_balance_openapi,
);

/// Tenant credit balance, mounted on the managed router.
pub const MANAGED_BILLING_ROUTES: &[RouteSpec] = &[BILLING_BALANCE];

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
        "summary": "Legacy x402 discovery pointer; no x402 rail is implemented, Lightning payment is L402",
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
    "Legacy x402 discovery pointer; no x402 rail is implemented, Lightning payment is L402",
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

/// Mount every spec on a router. The caller keeps the group's auth layer and
/// applies `with_state`, exactly as it did for hand-written routes.
pub fn mount_all<S>(mut router: Router<S>, specs: &[RouteSpec<S>]) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    for spec in specs {
        router = router.route(spec.path, (spec.build)());
    }
    router
}

/// Add one group to the OpenAPI document: live operations into `paths`,
/// registered ones into `x-conxian-registered` with their real status.
pub fn extend_openapi_group<S>(doc: &mut Value, specs: &[RouteSpec<S>]) {
    for spec in specs {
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

/// Add the whole registry to the OpenAPI document.
pub fn extend_openapi(doc: &mut Value) {
    extend_openapi_group(doc, AGENT_SURFACE_ROUTES);
    extend_openapi_group(doc, PUBLIC_ROUTES);
    extend_openapi_group(doc, PUBLIC_BILLING_ROUTES);
    extend_openapi_group(doc, FACILITATOR_ROUTES);
    extend_openapi_group(doc, PRIVATE_DOC_ROUTES);
    extend_openapi_group(doc, PUBLIC_FEE_ROUTES);
    extend_openapi_group(doc, AGENT_CORE_ROUTES);
    extend_openapi_group(doc, ROOT_ROUTES);
    extend_openapi_group(doc, ONBOARDING_OPERATOR_ROUTES);
    extend_openapi_group(doc, ONBOARDING_TENANT_ROUTES);
    extend_openapi_group(doc, ONBOARDING_SELF_SERVE_ROUTES);
    extend_openapi_group(doc, MANAGED_BILLING_ROUTES);
}

fn push_live<S>(out: &mut Vec<(String, String)>, specs: &[RouteSpec<S>]) {
    for spec in specs {
        if spec.is_published() {
            out.push((spec.method.as_str().to_string(), spec.openapi_path()));
        }
    }
}

/// Every live `(method, path)` the registry publishes, across all groups.
pub fn registry_live_operations() -> Vec<(String, String)> {
    let mut out = Vec::new();
    push_live(&mut out, AGENT_SURFACE_ROUTES);
    push_live(&mut out, PUBLIC_ROUTES);
    push_live(&mut out, PUBLIC_BILLING_ROUTES);
    push_live(&mut out, FACILITATOR_ROUTES);
    push_live(&mut out, PRIVATE_DOC_ROUTES);
    push_live(&mut out, PUBLIC_FEE_ROUTES);
    push_live(&mut out, AGENT_CORE_ROUTES);
    push_live(&mut out, ROOT_ROUTES);
    push_live(&mut out, ONBOARDING_OPERATOR_ROUTES);
    push_live(&mut out, ONBOARDING_TENANT_ROUTES);
    push_live(&mut out, ONBOARDING_SELF_SERVE_ROUTES);
    push_live(&mut out, MANAGED_BILLING_ROUTES);
    out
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
