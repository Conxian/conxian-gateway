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
        format!("/api/v1{}", self.path)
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
    for spec in AGENT_SURFACE_ROUTES.iter().chain(PUBLIC_ROUTES.iter()) {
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
