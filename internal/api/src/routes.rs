use crate::auth::auth_middleware;
use crate::m2m_auth::M2mAuthPolicy;
use crate::middleware::latency_tracker;
use crate::mor_webhook::{provider_from_env, KeyStore, MorWebhookState};
use crate::tenant::{managed_auth_middleware, ManagedAuth};
use crate::world_id;
use crate::AppState;
use crate::{admin, camt, handlers, l402_lightning::l402_lightning_filter, shadow_observation};
use axum::{
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, post},
    Router,
};
use std::time::Instant;

/// Builds the MoR webhook state from the environment, or `None` when the
/// provider or signing secret is unconfigured (the route is then not mounted).
///
/// A configured `MOR_WEBHOOK_DATABASE_URL` selects the durable Neon/Postgres
/// store; without it the webhook stays unconfigured rather than falling back to
/// a non-durable store, so an entitlement is never granted from volatile state.
fn mor_webhook_state_from_env(store: std::sync::Arc<dyn KeyStore>) -> Option<MorWebhookState> {
    let provider = provider_from_env()?;
    let secret = std::env::var("MOR_WEBHOOK_SECRET")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())?;
    Some(MorWebhookState {
        provider,
        secret,
        store,
    })
}

/// Builds the durable managed-key store from `MOR_WEBHOOK_DATABASE_URL`, if set.
/// Used both by the MoR webhook receiver and the managed-auth path so a key
/// minted by a webhook authenticates against the same store.
pub(crate) fn mor_key_store_from_env() -> Option<std::sync::Arc<dyn KeyStore>> {
    let database_url = std::env::var("MOR_WEBHOOK_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_lazy(&database_url)
        .ok()?;
    Some(std::sync::Arc::new(
        crate::mor_webhook_store::PgKeyStore::new(pool),
    ))
}

/// Applies the idempotent managed-key/onboarding schema migrations when
/// `MOR_WEBHOOK_DATABASE_URL` is configured.
///
/// Called once at startup before serving so the durable stores have their
/// tables. Returns `Ok(())` when the database is unconfigured (nothing to do),
/// and an error otherwise so a half-provisioned schema fails closed rather than
/// serving webhook/onboarding traffic against missing tables.
pub async fn init_managed_store() -> Result<(), String> {
    let audit_shared = crate::audit::shared_backend_requested();
    let database_url = match std::env::var("MOR_WEBHOOK_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(url) => url,
        None if audit_shared => {
            return Err("AUDIT_BACKEND requests the shared Postgres audit sink but \
                 MOR_WEBHOOK_DATABASE_URL is not configured"
                .into())
        }
        None => return Ok(()),
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .map_err(|e| format!("connect managed store: {e}"))?;
    crate::mor_webhook_store::run_migrations(&pool).await?;
    if audit_shared {
        let capacity = std::env::var("AUDIT_SINK_CAPACITY")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1024);
        let retention_days = std::env::var("AUDIT_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(90);
        crate::audit::set_global_audit_sink(std::sync::Arc::new(
            crate::audit::PostgresAuditSink::new(pool.clone(), capacity, retention_days),
        ));
    }
    crate::metered_usage_store::set_global(Some(std::sync::Arc::new(
        crate::metered_usage_store::MeteredUsageStore::new(pool.clone()),
    )));
    crate::tenant_customer_store::set_global(Some(std::sync::Arc::new(
        crate::tenant_customer_store::TenantCustomerStore::new(pool.clone()),
    )));
    crate::paystack_claim_store::set_global(Some(std::sync::Arc::new(
        crate::paystack_claim_store::PaystackClaimStore::new(pool.clone()),
    )));
    crate::payfast_claim_store::set_global(Some(std::sync::Arc::new(
        crate::payfast_claim_store::PayfastClaimStore::new(pool.clone()),
    )));
    crate::paystack_checkout::set_key_store(mor_key_store_from_env());
    crate::metered_charge_store::set_global(Some(std::sync::Arc::new(
        crate::metered_charge_store::MeteredChargeStore::new(pool.clone()),
    )));
    // Durable, cross-replica billing state (rate locks + verify idempotency).
    crate::billing_state::set_global(std::sync::Arc::new(
        crate::billing_state::PostgresBillingState::new(pool),
    ));
    Ok(())
}

/// Builds the self-serve onboarding API state (Gateway #713) from the
/// environment, or `None` when unconfigured.
///
/// The lane requires `ONBOARDING_TOKEN` (the no-card evaluation credential) and
/// a durable database (`MOR_WEBHOOK_DATABASE_URL`). Without a durable store the
/// routes are not mounted, so an entitlement is never granted from volatile
/// state — mirroring the MoR webhook's fail-closed mounting.
fn onboarding_api_from_env(
    key_store: Option<std::sync::Arc<dyn KeyStore>>,
) -> Option<crate::onboarding::OnboardingApi> {
    let database_url = std::env::var("MOR_WEBHOOK_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_lazy(&database_url)
        .ok()?;
    let store = std::sync::Arc::new(crate::onboarding_store::PgOnboardingStore::new(pool));
    let service = crate::onboarding::OnboardingService::from_env(store, key_store);
    crate::onboarding::OnboardingApi::from_env(service)
}

/// Builds the Genesis Credits API state from the environment, or `None` when
/// the operator token or a durable database is unconfigured.
///
/// The lane requires `CONTRIBUTION_LEDGER_TOKEN` (the operator credential that
/// authorises a verified-work award) and `MOR_WEBHOOK_DATABASE_URL` (the
/// durable ledger). Without a durable store the routes are not mounted, so a
/// balance is never accrued from volatile state — mirroring the onboarding and
/// MoR-webhook fail-closed mounting. Redemption credits land in the same
/// metered credit store the billing lane draws from.
fn contribution_api_from_env() -> Option<crate::contribution_ledger::ContributionApi> {
    let database_url = std::env::var("MOR_WEBHOOK_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_lazy(&database_url)
        .ok()?;
    let store = std::sync::Arc::new(crate::contribution_store::PgContributionStore::new(pool));
    crate::contribution_ledger::ContributionApi::from_env(
        store,
        Some(crate::billing::shared_credit_sink()),
    )
}

pub fn configure_routes(
    state: AppState,
    api_token: String,
    server_start: Instant,
    token_ttl_seconds: Option<u64>,
) -> Router {
    let token_for_auth = api_token.clone();
    let token_for_alex = api_token.clone();
    let token_for_bitflow = api_token.clone();

    // M2M bearer-auth policy (legacy / dual / jwt), resolved once from the
    // environment and shared by every authenticated route.
    let m2m_policy = std::sync::Arc::new(M2mAuthPolicy::from_env());
    let policy_for_auth = m2m_policy.clone();
    let policy_for_alex = m2m_policy.clone();
    let policy_for_bitflow = m2m_policy.clone();
    let policy_for_admin = m2m_policy.clone();

    // Durable managed-key store, shared by the MoR webhook receiver and the
    // managed-auth path so a webhook-minted key authenticates immediately.
    let mor_store = mor_key_store_from_env();

    // Multi-tenant managed-subscriber auth (managed API keys + Fusion JWT +
    // per-tenant rate limiting + Sentinel secret filtering).
    let managed_auth = ManagedAuth::from_env_with_store(&api_token, mor_store.clone());

    // `/health*` (liveness/readiness) and the static public RPC directory are
    // mounted from the shared registry, so the router and the OpenAPI document
    // are generated from one declaration and cannot drift.
    let public_routes = Router::new()
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::PUBLIC_ROUTES,
        ))
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::PUBLIC_BILLING_ROUTES,
        ))
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::FACILITATOR_ROUTES,
        ))
        // Card checkout: returns a Paystack hosted-checkout URL stamped with the
        // tenant. The price is server-side; the request names only a tenant and
        // an email. 503 when the rail has no plan and no amount.
        .route(
            "/billing/paystack/checkout",
            post(crate::paystack_checkout::checkout_handler),
        )
        // One-time claim for a completed hosted card checkout. The claim token
        // is returned by checkout and consumed here after Paystack verifies the
        // transaction, so the browser can receive a key the webhook never sees.
        .route(
            "/billing/paystack/claim",
            post(crate::paystack_checkout::claim_handler),
        )
        // Receipt-based recovery: the provider's reference and receipt email
        // prove the purchase when the original browser session is gone.
        .route(
            "/billing/paystack/recover",
            post(crate::paystack_checkout::recover_handler),
        )
        // Payfast hosted checkout: a signed form POST. The ITN marks the
        // one-time claim paid; the return page exchanges the claim token.
        .route(
            "/billing/payfast/checkout",
            post(crate::payfast::checkout_handler),
        )
        .route("/billing/payfast/itn", post(crate::payfast::itn_handler))
        .route(
            "/billing/payfast/claim",
            post(crate::payfast::claim_handler),
        )
        // Protocol-fee meter (#974): the market SDK posts a priced fee report
        // here after each settlement; the GET returns the gateway's own
        // aggregated report. Read-only accounting — no value moves.
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::PUBLIC_FEE_ROUTES,
        ))
        .with_state(state.clone());

    // Agent-payable verification: the metered relay lane. Mounted on the public
    // router with the L402 filter only, so an autonomous agent can obtain a
    // challenge and pay per call without an institutional API key. The handler
    // is a pure verification function: it moves no value and writes no state.
    // Without a working Lightning backend the challenge fails closed (503), so
    // this route never runs unpaid.
    let paid_routes = Router::new()
        .route("/verify", post(handlers::verify_attestation))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            l402_lightning_filter,
        ))
        .with_state(state.clone());

    let token_for_admin = api_token.clone();
    let admin_routes = Router::new()
        .route(
            "/releases/request-approval",
            post(admin::request_release_approval),
        )
        .route("/releases/decision", post(admin::submit_release_decision))
        .route(
            "/governance/decision",
            post(admin::submit_governance_decision),
        )
        .layer(middleware::from_fn(move |req, next| {
            auth_middleware(
                req,
                next,
                token_for_admin.clone(),
                policy_for_admin.clone(),
                server_start,
                token_ttl_seconds,
            )
        }))
        .with_state(state.clone());

    let private_routes = Router::new()
        // Installable/upgradeable module discovery and live rail health.
        .route("/modules", get(crate::modules::list_modules))
        .route("/modules/{name}", get(crate::modules::get_module))
        .route("/rails/health", get(crate::modules::rails_health))
        .route("/metrics", get(handlers::get_metrics))
        .route(
            "/bitcoin/mempool/telemetry",
            get(handlers::get_mempool_telemetry),
        )
        .route(
            "/bitcoin/core/shadow-observation",
            get(shadow_observation::get_bitcoin_core_shadow_observation),
        )
        .route("/state", get(handlers::get_state))
        .route("/treasury/syi", get(handlers::get_sovereign_yield_index))
        .route("/identity/exchange", post(handlers::exchange_identity))
        .route("/identity/resolve", post(handlers::resolve_identity_v1))
        .route(
            "/identity/resolve/machine",
            post(handlers::resolve_machine_identity),
        )
        .route(
            "/billing/usage/{tenant_id}",
            get(crate::usage_meter::get_usage),
        )
        .route(
            "/billing/metered/{tenant_id}",
            get(crate::metered_invoice::get_metered_amount),
        )
        .route(
            "/billing/invoice/charge/{tenant_id}",
            post(crate::metered_invoice::charge_metered_amount),
        )
        .route(
            "/billing/invoice/charge-cycle",
            post(crate::metered_invoice::charge_cycle),
        )
        .route("/fiat/session", post(handlers::create_fiat_session))
        .route("/fiat/webhook", post(handlers::verify_fiat_webhook))
        .route("/a2p/otp", post(handlers::send_otp))
        .route("/a2p/verify", post(handlers::verify_otp))
        .route("/erp/sync", post(handlers::sync_erp_ledger))
        .route("/settle", post(handlers::settle_job_card))
        .route("/iso20022/payment", post(handlers::generate_iso_payment))
        .route(
            "/iso20022/pain001",
            post(handlers::generate_iso_pain001_payment),
        )
        .route("/iso20022/pacs008", post(handlers::ingress_iso20022))
        .route("/iso20022/pacs009", post(handlers::ingress_iso20022))
        .route("/iso20022/camt053/generate", post(camt::generate_camt053))
        .route("/iso20022/camt054/generate", post(camt::generate_camt054))
        .route("/settlement/papss", post(handlers::ingress_papss))
        .route("/settlement/brics", post(handlers::ingress_brics))
        .route("/settlement/cips", post(handlers::ingress_cips))
        .route("/settlement/spfs", post(handlers::ingress_spfs))
        .route("/settlement/mbridge", post(handlers::ingress_mbridge))
        .route("/ingress/iso20022", post(handlers::ingress_iso20022))
        .route("/ingress/pain001", post(handlers::ingress_iso20022))
        .route(
            "/ingress/fdc3/payment",
            post(handlers::ingress_fdc3_payment),
        )
        .route("/fdc3/payment", post(handlers::ingress_fdc3_payment))
        .route("/ingress/papss", post(handlers::ingress_papss))
        .route("/ingress/brics", post(handlers::ingress_brics))
        .route("/ingress/cips", post(handlers::ingress_cips))
        .route("/ingress/spfs", post(handlers::ingress_spfs))
        .route("/ingress/mbridge", post(handlers::ingress_mbridge))
        .route(
            "/settlements/external",
            get(handlers::get_external_settlements),
        )
        .route(
            "/bounties/payouts/toggle",
            post(handlers::toggle_bounty_payouts),
        )
        .route("/pos/offline", post(handlers::handle_offline_pos))
        .route("/pos/event", post(handlers::ingress_pos_event))
        .route("/ingress/pos", post(handlers::ingress_pos_event))
        .route("/ingress/edi", post(handlers::ingress_edi_purchase_order))
        .route("/supply/edi", post(handlers::ingress_edi_purchase_order))
        .route("/invoicing/ubl", post(handlers::ingress_ubl_invoice))
        .route("/ingress/invoice", post(handlers::ingress_ubl_invoice))
        .route(
            "/compliance/zk-kyc",
            post(handlers::extract_zk_kyc_commitment),
        )
        .route("/ingress/kyc", post(handlers::extract_zk_kyc_commitment))
        .route("/pos/sync", post(handlers::sync_offline_receipts))
        .route("/handoff/status", get(handlers::get_handoff_status))
        .route("/handoff/update", post(handlers::update_handoff_state))
        .route("/chains/{chain}/height", get(handlers::get_chain_height))
        .route("/chains/{chain}/prepare", post(handlers::prepare_chain_tx))
        .route("/chains/{chain}/verify", post(handlers::verify_state_proof))
        .route(
            "/canton/cbtc/verify",
            post(handlers::verify_cbtc_attestation),
        )
        .route("/dlc/bond", post(handlers::create_dlc_bond))
        .route("/dlc/cet", post(handlers::create_dlc_cet))
        .route(
            "/musig2/aggregate-keys",
            post(handlers::aggregate_musig2_keys),
        )
        .route(
            "/musig2/aggregate-signatures",
            post(handlers::aggregate_musig2_signatures),
        )
        .route("/verify/worldcoin", post(world_id::verify_world_id))
        .route("/m2m/settle", post(handlers::settle_m2m))
        .route(
            "/canton/state/translate",
            post(handlers::translate_canton_state),
        )
        .route("/ccip/route", post(handlers::route_ccip_message))
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::PRIVATE_DOC_ROUTES,
        ));
    let private_routes = private_routes
        .layer(middleware::from_fn_with_state(
            state.clone(),
            l402_lightning_filter,
        ))
        .layer(middleware::from_fn(move |req, next| {
            auth_middleware(
                req,
                next,
                token_for_auth.clone(),
                policy_for_auth.clone(),
                server_start,
                token_ttl_seconds,
            )
        }))
        .with_state(state.clone());

    // ALEX remains private and bearer-authenticated, but its read-only quote,
    // unsigned preparation, and stably disabled execution surfaces are not a
    // paid/x402 capability boundary.
    let alex_routes =
        crate::route_registry::mount_all(Router::new(), crate::route_registry::ALEX_ROUTES)
            .layer(middleware::from_fn(move |req, next| {
                auth_middleware(
                    req,
                    next,
                    token_for_alex.clone(),
                    policy_for_alex.clone(),
                    server_start,
                    token_ttl_seconds,
                )
            }))
            .with_state(state.clone());

    // Payment control (P16 maker-checker) and reference-matched collections
    // (P17). Off by default: the routes are mounted only when
    // `PAYMENT_CONTROL_ENABLED` is set, so an unconfigured deployment exposes
    // nothing. The bearer layer is applied here for the same reason as ALEX —
    // these routes carry their own state and are merged after auth.
    let payment_routes = match crate::payment_control::from_env() {
        Some(control) => {
            let token_for_payments = api_token.clone();
            let policy_for_payments = m2m_policy.clone();
            Router::new()
                .route(
                    "/payments/intents",
                    post(crate::payment_control::create_intent),
                )
                .route(
                    "/payments/intents/{id}",
                    get(crate::payment_control::get_intent),
                )
                .route(
                    "/payments/intents/{id}/submit",
                    post(crate::payment_control::submit_intent),
                )
                .route(
                    "/payments/intents/{id}/approve",
                    post(crate::payment_control::approve_intent),
                )
                .route(
                    "/payments/intents/{id}/reject",
                    post(crate::payment_control::reject_intent),
                )
                .route(
                    "/payments/intents/{id}/release",
                    post(crate::payment_control::release_intent),
                )
                .route(
                    "/collections/references",
                    post(crate::payment_control::issue_reference),
                )
                .route(
                    "/collections/inbound",
                    post(crate::payment_control::record_inbound),
                )
                .route(
                    "/collections/statement",
                    get(crate::payment_control::get_statement),
                )
                .route(
                    "/payments/journal",
                    get(crate::payment_control::get_journal),
                )
                .layer(axum::Extension(control))
                .layer(middleware::from_fn(move |req, next| {
                    auth_middleware(
                        req,
                        next,
                        token_for_payments.clone(),
                        policy_for_payments.clone(),
                        server_start,
                        token_ttl_seconds,
                    )
                }))
        }
        None => Router::new(),
    };

    // Read-only multi-asset liquidity snapshot. Off by default: mounted only
    // when `LIQUIDITY_ENABLED` is truthy. Bearer-authenticated because balances
    // are treasury data. The service never moves funds; it reports what each
    // configured source returns and marks every other venue unavailable.
    let liquidity_routes = match crate::liquidity::LiquidityService::from_env() {
        Some(service) => {
            let token_for_liquidity = api_token.clone();
            let policy_for_liquidity = m2m_policy.clone();
            Router::new()
                .route(
                    "/liquidity/snapshot",
                    get(crate::liquidity::snapshot_handler),
                )
                .layer(axum::Extension(std::sync::Arc::new(service)))
                .layer(middleware::from_fn(move |req, next| {
                    auth_middleware(
                        req,
                        next,
                        token_for_liquidity.clone(),
                        policy_for_liquidity.clone(),
                        server_start,
                        token_ttl_seconds,
                    )
                }))
        }
        None => Router::new(),
    };

    // Non-custodial liquidity lease quote/policy. Off by default: mounted only
    // when `LIQUIDITY_LEASE_ENABLED` is truthy. The surface validates and prices
    // a proposed lease; it never opens channels, holds keys, or moves funds.
    let liquidity_lease_routes = if crate::liquidity_lease::enabled() {
        let token_for_lease = api_token.clone();
        let policy_for_lease = m2m_policy.clone();
        let lease_policy = std::sync::Arc::new(crate::liquidity_lease::LeasePolicy::from_env());
        Router::new()
            .route(
                "/liquidity/lease/policy",
                get(crate::liquidity_lease::policy_handler),
            )
            .route(
                "/liquidity/lease/quote",
                post(crate::liquidity_lease::quote_handler),
            )
            .layer(axum::Extension(lease_policy))
            .layer(axum::Extension(crate::liquidity_lease::market_from_env()))
            .layer(middleware::from_fn(move |req, next| {
                auth_middleware(
                    req,
                    next,
                    token_for_lease.clone(),
                    policy_for_lease.clone(),
                    server_start,
                    token_ttl_seconds,
                )
            }))
    } else {
        Router::new()
    };

    // Bitflow is the second registered venue. Same posture as ALEX: bearer
    // authenticated, no paid/x402 boundary, preparation only, execution stably
    // disabled.
    let bitflow_routes =
        crate::route_registry::mount_all(Router::new(), crate::route_registry::BITFLOW_ROUTES)
            .layer(middleware::from_fn(move |req, next| {
                auth_middleware(
                    req,
                    next,
                    token_for_bitflow.clone(),
                    policy_for_bitflow.clone(),
                    server_start,
                    token_ttl_seconds,
                )
            }))
            .with_state(state.clone());

    // Managed SaaS Gateway subscriber surface (`/api/v1/agent/*`), bound to
    // https://api.conxian-labs.com/v1/agent in production. Multi-tenant keys or
    // Fusion JWTs are accepted; legacy institutional bearer tokens remain valid.
    let managed_routes = Router::new()
        // Core agent operations (discovery root, capabilities, chains, settle,
        // verify) are mounted from the shared registry below, so the router and
        // the discovery document cannot drift.
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::AGENT_CORE_ROUTES,
        ))
        // Metered customer operations moved off the admin router so a `cxn_agent_*`
        // key can use them (gateway#1133). Same paths -> metering unchanged; both
        // are mounted from the shared registry below.
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::MANAGED_AGENT_ROUTES,
        ))
        // Tenant credit balance. Authenticated and scoped to the caller's own
        // tenant via `TenantContext` (previously published as authenticated but
        // mounted unauthenticated — cross-tenant read). Mounted from the shared
        // registry so the router and the discovery document cannot drift.
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::MANAGED_BILLING_ROUTES,
        ))
        .layer(middleware::from_fn_with_state(
            managed_auth.clone(),
            managed_auth_middleware,
        ))
        .with_state(state.clone());

    // Merchant-of-Record billing webhook (Gateway #507). Mounted only when a
    // provider and signing secret are configured; the route is not advertised
    // when unconfigured. The handler verifies the HMAC over the raw body before
    // any entitlement mutation (fail closed).
    let webhook_routes = match mor_store
        .as_ref()
        .and_then(|store| mor_webhook_state_from_env(store.clone()))
    {
        Some(webhook_state) => Router::new()
            .route(
                "/billing/mor/webhook",
                post(crate::mor_webhook::mor_webhook_handler),
            )
            .with_state(webhook_state),
        None => Router::new(),
    };

    // Self-serve onboarding API (Gateway #713). Provisioning operations
    // (`onboard`, `status`, `deploy`) are gated by the no-card onboarding token:
    // a tenant that failed at the key step has no key, so status and resume must
    // be reachable without one. Tenant self-service (`limits`, `usage`,
    // `rotate`, `revoke`) is gated by the managed tenant key, which also proves
    // the key is a working key. Both mount only when a durable store and the
    // onboarding token are configured (fail closed).
    let onboarding_routes = match onboarding_api_from_env(mor_store.clone()) {
        Some(api) => {
            let operator_routes = crate::route_registry::mount_all(
                Router::new(),
                crate::route_registry::ONBOARDING_OPERATOR_ROUTES,
            )
            .with_state(api.clone());
            let tenant_routes = crate::route_registry::mount_all(
                Router::new(),
                crate::route_registry::ONBOARDING_TENANT_ROUTES,
            )
            .layer(middleware::from_fn_with_state(
                managed_auth.clone(),
                managed_auth_middleware,
            ))
            .with_state(api.clone());
            // Open, no-token self-service signup. Mounted only when explicitly
            // enabled so the lane is off by default and cannot be opened by
            // accident. The global tenant cap is enforced inside the handler.
            let self_serve_routes = if api.self_serve_enabled {
                crate::route_registry::mount_all(
                    Router::new(),
                    crate::route_registry::ONBOARDING_SELF_SERVE_ROUTES,
                )
                .with_state(api)
            } else {
                Router::new()
            };
            operator_routes
                .merge(tenant_routes)
                .merge(self_serve_routes)
        }
        None => Router::new(),
    };

    // Fleet-agent device lifecycle (Track B). Mounted only when the manifest
    // signing key and the enrollment token are configured (fail closed). The
    // GET serves a signed desired-state manifest the device verifies against
    // its pinned key; the POST records the device's apply report.
    let device_routes = match crate::device::DeviceApi::from_env(std::sync::Arc::new(
        crate::device::DeviceRegistry::new(),
    )) {
        Some(api) => Router::new()
            .route(
                "/devices/{device_id}/desired-state",
                get(crate::device::get_desired_state).post(crate::device::put_desired_state),
            )
            .route(
                "/devices/{device_id}/report",
                post(crate::device::post_report),
            )
            .with_state(api),
        None => Router::new(),
    };

    // Genesis Credits contribution ledger (utility-only capital formation).
    // Mounted only when the operator token and a durable store are configured;
    // the award, summary and redeem handlers each require the operator token
    // (fail closed).
    let contribution_routes = match contribution_api_from_env() {
        Some(api) => Router::new()
            .route(
                "/contributions/award",
                post(crate::contribution_ledger::award_handler),
            )
            .route(
                "/contributions/redeem",
                post(crate::contribution_ledger::redeem_handler),
            )
            .route(
                "/contributions/{contributor}",
                get(crate::contribution_ledger::summary_handler),
            )
            .with_state(api),
        None => Router::new(),
    };

    Router::new()
        .merge(crate::route_registry::mount_all(
            Router::new(),
            crate::route_registry::ROOT_ROUTES,
        ))
        // Standards-based, unauthenticated API discovery (Gateway #711).
        .route("/openapi.json", get(crate::discovery::get_openapi))
        .route("/metrics", get(handlers::get_prometheus_metrics))
        .nest(
            "/api/v1",
            public_routes
                .merge(private_routes)
                .merge(paid_routes)
                .merge(alex_routes)
                .merge(bitflow_routes)
                .merge(managed_routes)
                .merge(webhook_routes)
                .merge(onboarding_routes)
                .merge(device_routes)
                .merge(contribution_routes)
                .merge(liquidity_routes)
                .merge(liquidity_lease_routes)
                .merge(payment_routes),
        )
        .nest("/admin/v1", admin_routes)
        // Must stay after every route and nest: `Router::layer` only wraps
        // routes registered before the call, so an earlier position silently
        // excluded the whole `/api/v1` and `/admin/v1` surface from counting.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            latency_tracker,
        ))
        .with_state(state.clone())
        .layer(DefaultBodyLimit::max(10 * 1024 * 1024)) // 10MB global body limit
}
