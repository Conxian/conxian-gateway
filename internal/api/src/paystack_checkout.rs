//! Paystack checkout initialiser — the "buy" half of the card rail.
//!
//! The webhook module (`mor_webhook`) turns a paid subscription into a
//! `cxn_agent_*` key. This module starts the journey: it asks Paystack for a
//! hosted checkout URL and stamps the tenant into `metadata`, which is the only
//! field the webhook trusts to decide whose key to mint.
//!
//! Two money rules, both deliberate:
//!
//! - **The amount is never taken from the request.** A caller supplies a tenant
//!   and an email; the price comes from the configured plan or a server-side
//!   amount. A client that could name its own price would be a client that pays
//!   one rand for a business subscription.
//! - **Nothing is enabled implicitly.** With no secret key, no plan code and no
//!   amount the endpoint answers 503 rather than inventing a default, so an
//!   unconfigured gateway cannot take money it cannot price.

use crate::mor_webhook::{mint_key_material, KeyStore};
use crate::tenant::TenantContext;
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_API_BASE: &str = "https://api.paystack.co";
const CHECKOUT_ENABLED_ENV: &str = "PAYSTACK_CHECKOUT_ENABLED";

/// Durable key store, set once by `init_managed_store`. Managed-key rotation
/// uses it so a card tenant (which has no onboarding record) can rotate
/// without inventing an onboarding row.
static KEY_STORE: OnceLock<Arc<dyn KeyStore>> = OnceLock::new();

pub(crate) fn set_key_store(store: Option<Arc<dyn KeyStore>>) {
    if let Some(store) = store {
        let _ = KEY_STORE.set(store);
    }
}
const DEFAULT_ALLOWED_CALLBACK_ORIGINS: &str = "https://www.conxian-labs.com";
const CLAIM_TTL_SECONDS: i32 = 30 * 60;
const CLAIM_KEY_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;

/// Server-side checkout configuration, resolved from the environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutConfig {
    pub secret_key: String,
    pub plan_code: Option<String>,
    pub amount_minor: Option<i64>,
    pub callback_url: Option<String>,
    pub api_base: String,
}

impl CheckoutConfig {
    /// Returns `None` when the rail is not configured, so the route can fail
    /// closed instead of starting a checkout it cannot complete.
    pub fn from_env() -> Option<Self> {
        let secret_key = std::env::var("PAYSTACK_SECRET_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())?;
        let plan_code = std::env::var("PAYSTACK_PLAN_CODE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let amount_minor = std::env::var("PAYSTACK_AMOUNT_MINOR")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| *v > 0);
        let callback_url = std::env::var("PAYSTACK_CALLBACK_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let api_base = std::env::var("PAYSTACK_API_BASE")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
        Some(Self {
            secret_key,
            plan_code,
            amount_minor,
            callback_url,
            api_base,
        })
    }

    /// A subscription when a plan is configured, otherwise a one-off payment.
    /// The distinction matters to the webhook: a subscription is minted by
    /// `subscription.create`, a one-off by `charge.success` carrying
    /// `grant: oneoff`.
    pub fn mode(&self) -> CheckoutMode {
        if self.plan_code.is_some() {
            CheckoutMode::Subscription
        } else if self.amount_minor.is_some() {
            CheckoutMode::OneOff
        } else {
            CheckoutMode::Unconfigured
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckoutMode {
    Subscription,
    OneOff,
    Unconfigured,
}

fn parse_flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Card checkout is opt-in. Settlement is not qualified yet, so a configured
/// Paystack key must not be enough to take money for a product that cannot
/// settle. The operator enables this only after the settlement gate is
/// qualified (Business #2299).
pub fn checkout_enabled() -> bool {
    std::env::var(CHECKOUT_ENABLED_ENV)
        .ok()
        .map(|value| parse_flag(&value))
        .unwrap_or(false)
}

#[derive(Debug, Deserialize)]
pub struct CheckoutRequest {
    pub tenant_id: String,
    pub email: String,
    /// The browser origin to return to after the hosted payment. Always
    /// validated against `PAYSTACK_ALLOWED_CALLBACK_ORIGINS`; absent falls back
    /// to the operator-configured `PAYSTACK_CALLBACK_URL`.
    #[serde(default)]
    pub callback_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CheckoutResponse {
    pub authorization_url: String,
    pub reference: String,
    pub mode: &'static str,
    /// One-time token the return page exchanges for the managed key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ClaimRequest {
    pub claim_token: String,
    pub reference: String,
}

/// Recover a key from the payment receipt instead of the original browser
/// session. Paystack emails the reference; the customer supplies the same
/// receipt email. Both must match the verified transaction.
#[derive(Debug, Deserialize)]
pub struct RecoverRequest {
    pub reference: String,
    pub email: String,
}

#[derive(Debug, Serialize)]
pub struct ClaimResponse {
    pub tenant_id: String,
    pub api_key: String,
    pub endpoint_url: String,
    pub tier: &'static str,
}

/// Builds the `transaction/initialize` body. Pure, so the money rules above are
/// testable without a network or a Paystack account.
pub fn initialize_body(
    config: &CheckoutConfig,
    req: &CheckoutRequest,
    reference: &str,
    callback_url: Option<&str>,
) -> serde_json::Value {
    let mut metadata = serde_json::json!({ "tenant_id": req.tenant_id });
    let mut body = serde_json::json!({
        "email": req.email,
        "currency": "ZAR",
        "reference": reference,
        "metadata": metadata.clone(),
    });
    if let Some(plan) = &config.plan_code {
        body["plan"] = serde_json::Value::String(plan.clone());
    } else if let Some(amount) = config.amount_minor {
        body["amount"] = serde_json::Value::from(amount);
        metadata["grant"] = serde_json::Value::String("oneoff".to_string());
        body["metadata"] = metadata;
    }
    if let Some(callback) = callback_url {
        body["callback_url"] = serde_json::Value::String(callback.to_string());
    }
    body
}

fn callback_origins() -> Vec<String> {
    std::env::var("PAYSTACK_ALLOWED_CALLBACK_ORIGINS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ALLOWED_CALLBACK_ORIGINS.to_string())
        .split(',')
        .map(|v| v.trim().trim_end_matches('/').to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .collect()
}

/// Validates a browser-supplied return URL. The gateway is the
/// open-redirect boundary for a hosted payment, so only exact HTTPS origins
/// (plus an explicit localhost origin in development) are accepted.
fn checked_callback(
    candidate: Option<&str>,
    configured: Option<&str>,
) -> Result<Option<String>, ()> {
    let raw = match candidate {
        Some(value) if !value.trim().is_empty() => value.trim(),
        _ => match configured {
            Some(value) if !value.trim().is_empty() => value.trim(),
            _ => return Ok(None),
        },
    };
    let parsed = reqwest::Url::parse(raw).map_err(|_| ())?;
    if parsed.username() != "" || parsed.password().is_some() {
        return Err(());
    }
    let host = parsed.host_str().ok_or(())?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };
    let allowed = callback_origins();
    if !allowed.contains(&origin.to_ascii_lowercase()) {
        return Err(());
    }
    if parsed.scheme() != "https"
        && !allowed
            .iter()
            .any(|o| o == &origin.to_ascii_lowercase() && o.starts_with("http://"))
    {
        return Err(());
    }
    Ok(Some(parsed.to_string()))
}

/// `POST /api/v1/agent/keys/rotate` — rotate the caller's managed key.
///
/// The caller is authenticated by the current key (or Fusion JWT) through the
/// managed-auth middleware. `mint_key` retires the previous active key and
/// inserts the new one in one transaction, so the old key stops working at the
/// same time the new one starts. The plaintext is returned exactly once.
pub async fn rotate_key_handler(
    Extension(ctx): Extension<TenantContext>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let store = KEY_STORE.get().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "managed key store is not configured".to_string(),
    ))?;
    let (api_key, hash) = mint_key_material();
    store
        .mint_key(&ctx.tenant_id, &hash, &ctx.tier)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(serde_json::json!({
        "tenant_id": ctx.tenant_id,
        "tier": ctx.tier,
        "api_key": api_key,
        "endpoint_url": public_endpoint(&ctx.tenant_id),
    })))
}

fn hash_claim_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn public_endpoint(tenant_id: &str) -> String {
    let base = std::env::var("PUBLIC_BASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("MANAGED_GATEWAY_ENDPOINT")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "https://api.conxian-labs.com".to_string());
    format!(
        "{}/api/v1/agent?tenant={}",
        base.trim_end_matches('/'),
        urlencoding::encode(tenant_id)
    )
}

async fn fetch_paystack_transaction(
    config: &CheckoutConfig,
    reference: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let client = http_client();
    let response = client
        .get(format!(
            "{}/transaction/verify/{}",
            config.api_base,
            urlencoding::encode(reference)
        ))
        .bearer_auth(&config.secret_key)
        .send()
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "payment provider unreachable".to_string(),
            )
        })?;
    let status = response.status();
    let payload: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() || payload.get("status").and_then(|v| v.as_bool()) != Some(true) {
        return Err((
            StatusCode::PAYMENT_REQUIRED,
            "the payment provider did not confirm the transaction".to_string(),
        ));
    }
    let data = payload.get("data").cloned().unwrap_or_default();
    if data.get("status").and_then(|v| v.as_str()) != Some("success") {
        return Err((
            StatusCode::PAYMENT_REQUIRED,
            "the payment is not settled yet".to_string(),
        ));
    }
    Ok(data)
}

fn validate_paid_transaction(
    data: &serde_json::Value,
    config: &CheckoutConfig,
    tenant_id: &str,
) -> Result<(), (StatusCode, String)> {
    let paid_tenant = data
        .pointer("/metadata/tenant_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if paid_tenant != tenant_id {
        return Err((
            StatusCode::BAD_REQUEST,
            "the payment does not belong to this tenant".to_string(),
        ));
    }
    if let Some(plan) = &config.plan_code {
        let paid_plan = data
            .pointer("/plan/plan_code")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if paid_plan != plan {
            return Err((
                StatusCode::PAYMENT_REQUIRED,
                "the payment plan does not match this checkout".to_string(),
            ));
        }
    } else if let Some(amount) = config.amount_minor {
        let paid_amount = data.get("amount").and_then(|v| v.as_i64()).unwrap_or(-1);
        if paid_amount < amount {
            return Err((
                StatusCode::PAYMENT_REQUIRED,
                "the paid amount is below the configured price".to_string(),
            ));
        }
    }
    Ok(())
}

fn receipt_email_matches(data: &serde_json::Value, email: &str) -> bool {
    let paid = data
        .pointer("/customer/email")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    !paid.is_empty() && paid == email.trim().to_ascii_lowercase()
}

/// HTTP handler: create a Paystack checkout for one tenant.
pub(crate) async fn checkout_handler(
    Json(req): Json<CheckoutRequest>,
) -> Result<Json<CheckoutResponse>, (StatusCode, String)> {
    if req.tenant_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "tenant_id is required".to_string()));
    }
    if !req.email.contains('@') {
        return Err((
            StatusCode::BAD_REQUEST,
            "a valid email is required".to_string(),
        ));
    }
    let config = CheckoutConfig::from_env().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "card checkout is not configured".to_string(),
    ))?;
    let mode = config.mode();
    if mode == CheckoutMode::Unconfigured {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "card checkout has neither a plan code nor an amount".to_string(),
        ));
    }
    if !checkout_enabled() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "card checkout is not enabled until settlement is qualified".to_string(),
        ));
    }

    // The return page needs a one-time claim to obtain a key the browser can
    // actually see. Without the durable claim store, taking a card payment would
    // mint a server-to-server key nobody can retrieve, so fail closed first.
    let claim_store = crate::paystack_claim_store::global().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "card key claims are not configured".to_string(),
    ))?;

    let callback = checked_callback(req.callback_url.as_deref(), config.callback_url.as_deref())
        .map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                "callback_url is not allowed".to_string(),
            )
        })?;

    // Paystack echoes this reference and it is also the claim row key. Generating
    // it here (rather than accepting one from the browser) prevents a caller from
    // claiming someone else's checkout.
    let reference = format!("cxcard_{}", uuid::Uuid::new_v4().simple());
    let claim_token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let claim_hash = hash_claim_token(&claim_token);
    claim_store
        .create(&claim_hash, &req.tenant_id, &reference, CLAIM_TTL_SECONDS)
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "card key claims are temporarily unavailable".to_string(),
            )
        })?;

    let body = initialize_body(&config, &req, &reference, callback.as_deref());
    let client = http_client();
    let response = client
        .post(format!("{}/transaction/initialize", config.api_base))
        .bearer_auth(&config.secret_key)
        .json(&body)
        .send()
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "payment provider unreachable".to_string(),
            )
        })?;

    let status = response.status();
    let payload: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() || payload.get("status").and_then(|v| v.as_bool()) != Some(true) {
        // The provider's message is not echoed: it can name internal settings.
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("payment provider rejected the checkout ({status})"),
        ));
    }
    let data = payload.get("data").cloned().unwrap_or_default();
    let authorization_url = data
        .get("authorization_url")
        .and_then(|v| v.as_str())
        .ok_or((
            StatusCode::BAD_GATEWAY,
            "payment provider returned no checkout url".to_string(),
        ))?
        .to_string();
    Ok(Json(CheckoutResponse {
        authorization_url,
        reference,
        mode: match mode {
            CheckoutMode::Subscription => "subscription",
            CheckoutMode::OneOff => "oneoff",
            CheckoutMode::Unconfigured => "unconfigured",
        },
        claim_token: Some(claim_token),
    }))
}

pub(crate) async fn mint_managed_key(tenant_id: &str) -> Result<String, (StatusCode, String)> {
    let key_store = crate::routes::mor_key_store_from_env().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "managed key store is not configured".to_string(),
    ))?;
    let minter = crate::billing::StoreKeyMinter::new(Some(key_store));
    crate::billing::KeyMinter::mint(
        &minter,
        tenant_id,
        "managed",
        now_secs() + CLAIM_KEY_TTL_SECONDS,
    )
    .await
    .map_err(|_| (StatusCode::BAD_GATEWAY, "key mint failed".to_string()))
}

/// `POST /api/v1/billing/paystack/claim` — exchange a one-time claim token for a
/// freshly minted key.
///
/// The gateway verifies the transaction directly with Paystack before minting.
/// The webhook may mint a second key if it arrives later, but
/// `PgKeyStore::apply_event_atomic` will not supersede an active key, so the
/// key returned here survives.
pub(crate) async fn claim_handler(
    Json(req): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, (StatusCode, String)> {
    let claim_token = req.claim_token.trim();
    if claim_token.len() < 32 || claim_token.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, "invalid claim token".to_string()));
    }
    if req.reference.trim().is_empty() || req.reference.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, "invalid reference".to_string()));
    }
    let store = crate::paystack_claim_store::global().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "card key claims are not configured".to_string(),
    ))?;
    let config = CheckoutConfig::from_env().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "card checkout is not configured".to_string(),
    ))?;
    let claim_hash = hash_claim_token(claim_token);
    let tenant_id = store
        .pending(&claim_hash, req.reference.trim())
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "claim lookup failed".to_string(),
            )
        })?
        .ok_or((
            StatusCode::NOT_FOUND,
            "claim not found or expired".to_string(),
        ))?;

    let transaction = fetch_paystack_transaction(&config, req.reference.trim()).await?;
    validate_paid_transaction(&transaction, &config, &tenant_id)?;

    let consumed = store
        .mark_claimed(&claim_hash, req.reference.trim())
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "claim consume failed".to_string(),
            )
        })?;
    if !consumed {
        return Err((StatusCode::CONFLICT, "claim already used".to_string()));
    }

    let api_key = match mint_managed_key(&tenant_id).await {
        Ok(key) => key,
        Err(error) => {
            // The claim is only burned once the key exists; a transient mint
            // error must leave the customer able to retry.
            let _ = store.reopen(&claim_hash).await;
            return Err(error);
        }
    };

    Ok(Json(ClaimResponse {
        tenant_id: tenant_id.clone(),
        api_key,
        endpoint_url: public_endpoint(&tenant_id),
        tier: "managed",
    }))
}

/// `POST /api/v1/billing/paystack/recover` — recover a key from the receipt.
///
/// The caller must present the Paystack reference and the email on the receipt.
/// The gateway verifies both against the provider before rotating the tenant's
/// managed key. This does not depend on the browser session that started the
/// checkout.
pub(crate) async fn recover_handler(
    Json(req): Json<RecoverRequest>,
) -> Result<Json<ClaimResponse>, (StatusCode, String)> {
    let reference = req.reference.trim();
    let email = req.email.trim();
    if reference.is_empty() || reference.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, "invalid reference".to_string()));
    }
    if email.len() < 3 || email.len() > 254 || !email.contains('@') {
        return Err((StatusCode::BAD_REQUEST, "invalid email".to_string()));
    }
    let config = CheckoutConfig::from_env().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "card checkout is not configured".to_string(),
    ))?;
    let transaction = fetch_paystack_transaction(&config, reference).await?;
    let tenant_id = transaction
        .pointer("/metadata/tenant_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if tenant_id.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "the payment does not identify a tenant".to_string(),
        ));
    }
    validate_paid_transaction(&transaction, &config, &tenant_id)?;
    if !receipt_email_matches(&transaction, email) {
        return Err((
            StatusCode::FORBIDDEN,
            "the receipt email does not match this payment".to_string(),
        ));
    }
    let api_key = mint_managed_key(&tenant_id).await?;
    Ok(Json(ClaimResponse {
        tenant_id: tenant_id.clone(),
        api_key,
        endpoint_url: public_endpoint(&tenant_id),
        tier: "managed",
    }))
}

/// Paystack sits behind Cloudflare, which answers `403 error code: 1010` when a
/// request carries no `User-Agent` — measured 2026-12-16 against
/// `POST /transaction/initialize` with the sealed test key: an empty agent was
/// rejected, `reqwest/0.12.9` and `conxian-gateway/0.1.5` were both accepted.
/// reqwest's default passes today, but a payment provider's edge filter is not
/// something to inherit silently from a library default.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("conxian-gateway/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("build the Paystack HTTP client")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rotate_key_handler_refuses_without_a_store_and_mints_with_one() {
        let ctx = TenantContext {
            tenant_id: "tenant-rotate".to_string(),
            tier: "business".to_string(),
        };
        let configured = KEY_STORE.get().is_some();
        let result = rotate_key_handler(Extension(ctx)).await;

        if configured {
            let axum::Json(body) = result.expect("a configured store must mint");
            let key = body["api_key"].as_str().unwrap_or_default();
            assert!(!key.is_empty(), "minting must return key material");
            assert_eq!(body["tenant_id"], "tenant-rotate");
            let endpoint = body["endpoint_url"].as_str().unwrap_or_default();
            assert!(
                endpoint.contains("tenant-rotate"),
                "endpoint must address the rotating tenant, got {endpoint}"
            );
        } else {
            let (status, message) = result.expect_err("no store must refuse");
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(
                message.contains("not configured"),
                "refusal must name the cause, got {message}"
            );
        }
    }

    fn config(plan: Option<&str>, amount: Option<i64>) -> CheckoutConfig {
        CheckoutConfig {
            secret_key: "sk_test_x".to_string(),
            plan_code: plan.map(str::to_string),
            amount_minor: amount,
            callback_url: Some("https://example.test/done".to_string()),
            api_base: DEFAULT_API_BASE.to_string(),
        }
    }

    fn request() -> CheckoutRequest {
        CheckoutRequest {
            tenant_id: "tenant-1".to_string(),
            email: "buyer@example.test".to_string(),
            callback_url: None,
        }
    }

    #[test]
    fn plan_mode_sends_the_plan_and_no_amount() {
        let body = initialize_body(
            &config(Some("PLN_abc"), None),
            &request(),
            "cxcard_test",
            Some("https://example.test/done"),
        );
        assert_eq!(body["plan"], "PLN_abc");
        assert!(body.get("amount").is_none(), "the plan sets the price");
        assert_eq!(body["metadata"]["tenant_id"], "tenant-1");
        assert!(body["metadata"].get("grant").is_none());
        assert_eq!(body["currency"], "ZAR");
    }

    #[test]
    fn one_off_mode_sends_a_server_side_amount_and_marks_the_grant() {
        let body = initialize_body(
            &config(None, Some(400_000)),
            &request(),
            "cxcard_test",
            Some("https://example.test/done"),
        );
        assert_eq!(body["amount"], 400_000);
        assert_eq!(body["metadata"]["grant"], "oneoff");
        assert!(body.get("plan").is_none());
    }

    #[test]
    fn checkout_flag_requires_an_explicit_truthy_value() {
        for value in ["1", "true", "TRUE", "yes", "on", " true "] {
            assert!(parse_flag(value), "{value} should enable checkout");
        }
        for value in ["", "0", "false", "no", "off", "enabled"] {
            assert!(!parse_flag(value), "{value} should not enable checkout");
        }
    }

    #[test]
    fn mode_is_unconfigured_without_plan_or_amount() {
        assert_eq!(config(None, None).mode(), CheckoutMode::Unconfigured);
        assert_eq!(
            config(Some("PLN_abc"), None).mode(),
            CheckoutMode::Subscription
        );
        assert_eq!(config(None, Some(1)).mode(), CheckoutMode::OneOff);
    }

    #[test]
    fn callback_url_is_passed_through_when_configured() {
        let body = initialize_body(
            &config(Some("PLN_abc"), None),
            &request(),
            "cxcard_test",
            Some("https://example.test/done"),
        );
        assert_eq!(body["callback_url"], "https://example.test/done");
    }

    #[test]
    fn the_reference_is_gateway_generated_and_sent_to_paystack() {
        let body = initialize_body(
            &config(Some("PLN_abc"), None),
            &request(),
            "cxcard_test",
            None,
        );
        assert_eq!(body["reference"], "cxcard_test");
    }

    #[test]
    fn callback_validation_accepts_the_site_and_rejects_other_origins() {
        assert!(checked_callback(
            Some("https://www.conxian-labs.com/console/card-return/"),
            None
        )
        .is_ok());
        assert!(checked_callback(Some("https://evil.example/steal"), None).is_err());
        assert!(checked_callback(
            Some("http://www.conxian-labs.com/console/card-return/"),
            None
        )
        .is_err());
        assert!(checked_callback(Some("https://user:pass@www.conxian-labs.com/"), None).is_err());
    }

    #[test]
    fn claim_hashes_are_not_reversible_plaintext() {
        let hash = hash_claim_token("a".repeat(64).as_str());
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, "a".repeat(64));
    }

    #[tokio::test]
    async fn verification_accepts_a_settled_transaction_for_the_claim_tenant() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/transaction/verify/cxcard_test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": true,
                "data": {
                    "status": "success",
                    "amount": 400_000,
                    "metadata": { "tenant_id": "tenant-1" }
                }
            })))
            .mount(&server)
            .await;
        let mut cfg = config(None, Some(400_000));
        cfg.api_base = server.uri();
        let transaction = fetch_paystack_transaction(&cfg, "cxcard_test")
            .await
            .expect("settled transaction");
        assert!(validate_paid_transaction(&transaction, &cfg, "tenant-1").is_ok());
    }

    #[tokio::test]
    async fn verification_rejects_a_transaction_for_another_tenant() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/transaction/verify/cxcard_test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": true,
                "data": {
                    "status": "success",
                    "amount": 400_000,
                    "metadata": { "tenant_id": "tenant-2" }
                }
            })))
            .mount(&server)
            .await;
        let mut cfg = config(None, Some(400_000));
        cfg.api_base = server.uri();
        let transaction = fetch_paystack_transaction(&cfg, "cxcard_test")
            .await
            .expect("settled transaction");
        assert!(validate_paid_transaction(&transaction, &cfg, "tenant-1").is_err());
    }

    #[test]
    fn receipt_recovery_requires_the_verified_customer_email() {
        let paid = serde_json::json!({
            "customer": { "email": "Buyer@Example.test" },
            "metadata": { "tenant_id": "tenant-1" }
        });
        assert!(receipt_email_matches(&paid, "buyer@example.test"));
        assert!(!receipt_email_matches(&paid, "other@example.test"));
        assert!(!receipt_email_matches(
            &serde_json::json!({}),
            "buyer@example.test"
        ));
    }

    #[tokio::test]
    async fn http_client_sends_an_explicit_user_agent() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let _ = http_client().get(server.uri()).send().await;

        let requests = server.received_requests().await.expect("recorded requests");
        let agent = requests
            .first()
            .and_then(|request| request.headers.get("user-agent"))
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            agent.starts_with("conxian-gateway/"),
            "Paystack answers 403 error 1010 to a request without a User-Agent; got {agent:?}"
        );
    }
}
