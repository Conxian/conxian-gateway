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

use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

const DEFAULT_API_BASE: &str = "https://api.paystack.co";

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

#[derive(Debug, Deserialize)]
pub struct CheckoutRequest {
    pub tenant_id: String,
    pub email: String,
}

#[derive(Debug, Serialize)]
pub struct CheckoutResponse {
    pub authorization_url: String,
    pub reference: String,
    pub mode: &'static str,
}

/// Builds the `transaction/initialize` body. Pure, so the money rules above are
/// testable without a network or a Paystack account.
pub fn initialize_body(config: &CheckoutConfig, req: &CheckoutRequest) -> serde_json::Value {
    let mut metadata = serde_json::json!({ "tenant_id": req.tenant_id });
    let mut body = serde_json::json!({
        "email": req.email,
        "currency": "ZAR",
        "metadata": metadata.clone(),
    });
    if let Some(plan) = &config.plan_code {
        body["plan"] = serde_json::Value::String(plan.clone());
    } else if let Some(amount) = config.amount_minor {
        body["amount"] = serde_json::Value::from(amount);
        metadata["grant"] = serde_json::Value::String("oneoff".to_string());
        body["metadata"] = metadata;
    }
    if let Some(callback) = &config.callback_url {
        body["callback_url"] = serde_json::Value::String(callback.clone());
    }
    body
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

    let body = initialize_body(&config, &req);
    let client = reqwest::Client::new();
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
    let reference = data
        .get("reference")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(Json(CheckoutResponse {
        authorization_url,
        reference,
        mode: match mode {
            CheckoutMode::Subscription => "subscription",
            CheckoutMode::OneOff => "oneoff",
            CheckoutMode::Unconfigured => "unconfigured",
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
    }

    #[test]
    fn plan_mode_sends_the_plan_and_no_amount() {
        let body = initialize_body(&config(Some("PLN_abc"), None), &request());
        assert_eq!(body["plan"], "PLN_abc");
        assert!(body.get("amount").is_none(), "the plan sets the price");
        assert_eq!(body["metadata"]["tenant_id"], "tenant-1");
        assert!(body["metadata"].get("grant").is_none());
        assert_eq!(body["currency"], "ZAR");
    }

    #[test]
    fn one_off_mode_sends_a_server_side_amount_and_marks_the_grant() {
        let body = initialize_body(&config(None, Some(400_000)), &request());
        assert_eq!(body["amount"], 400_000);
        assert_eq!(body["metadata"]["grant"], "oneoff");
        assert!(body.get("plan").is_none());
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
        let body = initialize_body(&config(Some("PLN_abc"), None), &request());
        assert_eq!(body["callback_url"], "https://example.test/done");
    }
}
