//! Metered-usage invoice computation.
//!
//! The `$200/mo` base fee is a Paystack subscription (already billed); this
//! module prices the *usage* on top of it — relay, RWA and settlement — from
//! the persisted counters in `metered_usage`, and converts the USD-cent total
//! to ZAR for the Paystack charge.
//!
//! Pricing constants are the canonical rate card from `conxian_engine::billing`
//! (ADR-009), so this cannot drift from the site or the engine.

/// A tenant's metered amount for one period, priced and converted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeteredAmount {
    pub relay_messages: u64,
    pub rwa_verifications: u64,
    pub settlement_ops: u64,
    /// Metered cost in USD cents, enterprise discount applied, base excluded.
    pub usd_cents: u64,
    /// The same amount in ZAR cents (minor units) at the configured rate.
    pub zar_cents: u64,
}

/// Metered-only cost (the `$200/mo` base is a separate subscription).
///
/// Delegates to [`conxian_engine::billing::metered_cost_cents`] so the invoice
/// and the MRR report cannot price the same usage differently, and the
/// enterprise discount applies only to relay messages above the threshold, so
/// the bill never falls when usage rises (gateway #1469).
pub use conxian_engine::billing::metered_cost_cents;

/// Convert USD cents to ZAR cents at the given ZAR-per-USD rate.
///
/// `zar_per_usd` is a float (e.g. `17.367`); a single FX conversion is not
/// consensus-critical, so a float is acceptable here. Rounds to the nearest
/// ZAR cent.
pub fn usd_cents_to_zar_cents(usd_cents: u64, zar_per_usd: f64) -> u64 {
    let zar_cents = (usd_cents as f64 / 100.0) * zar_per_usd * 100.0;
    zar_cents.round().max(0.0) as u64
}

/// The operator-set ZAR/USD rate, or a documented default.
///
/// Kept deterministic and auditable (no live FX dependency); an operator can
/// refresh it on their own schedule. Default is the 2026-11-30 rate used to
/// quote the base fee.
pub fn zar_per_usd_from_env() -> f64 {
    std::env::var("PAYSTACK_ZAR_PER_USD")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(17.367)
}

/// Price one period's persisted counters and convert to ZAR.
pub fn price_usage(relay: u64, rwa: u64, settlement: u64, zar_per_usd: f64) -> MeteredAmount {
    let usd_cents = metered_cost_cents(relay, rwa, settlement);
    MeteredAmount {
        relay_messages: relay,
        rwa_verifications: rwa,
        settlement_ops: settlement,
        usd_cents,
        zar_cents: usd_cents_to_zar_cents(usd_cents, zar_per_usd),
    }
}

/// `GET /billing/metered/{tenant_id}` — the metered amount (base excluded) for
/// the tenant's current period, read from the persisted counters.
///
/// Operator-only, mounted on the private routes. Returns 503 when no durable
/// store is configured, so a volatile deployment can never quote a bill it
/// could not later reproduce.
pub async fn get_metered_amount(
    axum::extract::Path(tenant_id): axum::extract::Path<String>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, axum::Json<serde_json::Value>)>
{
    let Some(store) = crate::metered_usage_store::global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({
                "error": "metered_usage_disabled",
                "detail": "a durable database (MOR_WEBHOOK_DATABASE_URL) is required to quote a metered amount",
            })),
        ));
    };
    let now = crate::usage_meter::now_epoch_secs();
    let period_start = (now - (now % crate::usage_meter::USAGE_PERIOD_SECONDS)) as i64;
    let row = store
        .read(&tenant_id, period_start)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "metered_store_unavailable", "detail": e.to_string() })),
            )
        })?
        .unwrap_or_default();
    let amount = price_usage(
        row.relay_messages.max(0) as u64,
        row.rwa_verifications.max(0) as u64,
        row.settlement_ops.max(0) as u64,
        zar_per_usd_from_env(),
    );
    Ok(axum::Json(serde_json::json!({
        "tenant_id": tenant_id,
        "period_start": period_start,
        "relay_messages": amount.relay_messages,
        "rwa_verifications": amount.rwa_verifications,
        "settlement_ops": amount.settlement_ops,
        "usd_cents": amount.usd_cents,
        "zar_cents": amount.zar_cents,
        "zar_per_usd": zar_per_usd_from_env(),
        "base_fee_billed_separately": true,
    })))
}

/// Builds the `transaction/initialize` body for a metered-usage charge.
///
/// Pure and mirroring `paystack_checkout::initialize_body`, but the amount is
/// the per-tenant metered total (not the env amount) and the metadata carries
/// `grant: "metered"` so the webhook never mistakes a usage charge for a
/// subscription (`subscription.create`) or a one-off grant (`grant: oneoff`).
pub fn metered_charge_body(
    config: &crate::paystack_checkout::CheckoutConfig,
    tenant_id: &str,
    email: &str,
    amount_minor: i64,
    reference: &str,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "email": email,
        "currency": "ZAR",
        "amount": amount_minor,
        "reference": reference,
        "metadata": { "tenant_id": tenant_id, "grant": "metered" },
    });
    if let Some(callback) = &config.callback_url {
        body["callback_url"] = serde_json::Value::String(callback.clone());
    }
    body
}

/// A deterministic, provider-unique reference for one `(tenant, period)`.
///
/// Paystack rejects a duplicate `reference`, so this is the provider-side
/// backstop for idempotency: even if two gateways race past the local
/// `metered_charges` dedup, only one can ever initialize a transaction for the
/// same period.
pub fn metered_reference(tenant_id: &str, period_start: i64, attempt: i32) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(tenant_id.as_bytes());
    hasher.update(b":");
    hasher.update(period_start.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(attempt.to_string().as_bytes());
    let digest = hasher.finalize();
    format!("cxn_meter_{}", hex::encode(&digest[..8]))
}

/// Charge one tenant for one explicit `(tenant, period)` — the idempotent core
/// shared by the single-tenant endpoint and the period-end cycle.
///
/// Idempotency is two-layered:
/// * local: `metered_charges` rejects a second `(tenant, period)` row, and
///   `already_charged` short-circuits before any network call;
/// * provider: the deterministic `metered_reference` makes Paystack reject a
///   duplicate transaction even if two gateways race past the local check.
async fn charge_tenant_for_period(
    tenant_id: &str,
    period_start: i64,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, axum::Json<serde_json::Value>)>
{
    let Some(store) = crate::metered_usage_store::global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "error": "metered_usage_disabled" })),
        ));
    };
    let row = store
        .read(tenant_id, period_start)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "metered_store_unavailable", "detail": e.to_string() })),
            )
        })?
        .unwrap_or_default();
    let amount = price_usage(
        row.relay_messages.max(0) as u64,
        row.rwa_verifications.max(0) as u64,
        row.settlement_ops.max(0) as u64,
        zar_per_usd_from_env(),
    );
    if amount.zar_cents == 0 {
        return Ok(axum::Json(serde_json::json!({
            "status": "nothing_to_charge",
            "tenant_id": tenant_id,
            "period_start": period_start,
            "zar_cents": 0,
        })));
    }

    // Idempotency gate: never call the provider for a period whose charge is
    // still `initiated` or has resolved to `paid`. A `failed` charge is
    // re-attempted with the next attempt number (and a fresh reference).
    let Some(charge_store) = crate::metered_charge_store::global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "error": "metered_charge_store_disabled" })),
        ));
    };
    let state = charge_store
        .get_state(tenant_id, period_start)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "metered_charge_store_unavailable", "detail": e.to_string() })),
            )
        })?;
    let attempt = match &state {
        Some((_, status, _)) if status == "paid" || status == "initiated" => {
            return Ok(axum::Json(serde_json::json!({
                "status": "already_charged",
                "tenant_id": tenant_id,
                "period_start": period_start,
                "zar_cents": amount.zar_cents,
            })));
        }
        Some((_, _, last_attempt)) => last_attempt + 1,
        None => 0,
    };
    let retrying = state.is_some();

    let Some(customer_store) = crate::tenant_customer_store::global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "error": "tenant_customer_mapping_disabled" })),
        ));
    };
    let customer = customer_store
        .get(tenant_id)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "tenant_customer_store_unavailable", "detail": e.to_string() })),
            )
        })?;
    let email = customer
        .and_then(|(_, email)| email)
        .filter(|e| e.contains('@'))
        .ok_or_else(|| {
            (
                axum::http::StatusCode::CONFLICT,
                axum::Json(serde_json::json!({
                    "error": "tenant_customer_missing",
                    "detail": "the tenant has usage but no Paystack customer email; a subscription.create webhook must arrive first",
                })),
            )
        })?;
    let Some(config) = crate::paystack_checkout::CheckoutConfig::from_env() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "error": "checkout_not_configured" })),
        ));
    };

    let reference = metered_reference(tenant_id, period_start, attempt);
    let body = metered_charge_body(
        &config,
        tenant_id,
        &email,
        amount.zar_cents as i64,
        &reference,
    );
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/transaction/initialize", config.api_base))
        .bearer_auth(&config.secret_key)
        .json(&body)
        .send()
        .await
        .map_err(|_| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "payment_provider_unreachable" })),
            )
        })?;
    let status = response.status();
    let payload: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() || payload.get("status").and_then(|v| v.as_bool()) != Some(true) {
        return Err((
            axum::http::StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({
                "error": "payment_provider_rejected",
                "status": status.as_u16(),
            })),
        ));
    }
    let data = payload.get("data").cloned().unwrap_or_default();
    let authorization_url = data
        .get("authorization_url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "no_authorization_url" })),
            )
        })?
        .to_string();

    // Record the charge. A `false` means a concurrent writer already recorded
    // it; that is still correct because the deterministic reference means the
    // provider accepted at most one transaction. A retry overwrites the failed
    // row in place; the fresh attempt number guarantees a new reference.
    let now = crate::usage_meter::now_epoch_secs() as i64;
    let _ = if retrying {
        charge_store
            .reinitiate(
                tenant_id,
                period_start,
                &reference,
                &authorization_url,
                attempt,
                now,
            )
            .await
    } else {
        charge_store
            .record(
                tenant_id,
                period_start,
                &reference,
                &authorization_url,
                "initiated",
                attempt,
                now,
            )
            .await
    };

    Ok(axum::Json(serde_json::json!({
        "status": "charged",
        "tenant_id": tenant_id,
        "period_start": period_start,
        "usd_cents": amount.usd_cents,
        "zar_cents": amount.zar_cents,
        "reference": reference,
        "attempt": attempt,
        "authorization_url": authorization_url,
    })))
}

/// `POST /billing/invoice/charge/{tenant_id}` — charge the current period's
/// metered amount to the tenant's stored Paystack customer (idempotent per
/// period).
///
/// Operator-only, mounted on the private routes. Fails closed (503) when the
/// durable store, the customer mapping, or the Paystack rail is unconfigured.
pub async fn charge_metered_amount(
    axum::extract::Path(tenant_id): axum::extract::Path<String>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, axum::Json<serde_json::Value>)>
{
    let now = crate::usage_meter::now_epoch_secs();
    let period_start = (now - (now % crate::usage_meter::USAGE_PERIOD_SECONDS)) as i64;
    charge_tenant_for_period(&tenant_id, period_start).await
}

/// `POST /billing/invoice/charge-cycle` — charge every tenant for every
/// complete, uncharged period. This is the period-end trigger target: it walks
/// whatever is due (including periods missed during an outage) and is
/// idempotent, so a cron/operator may call it as often as it likes.
pub async fn charge_cycle(
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, axum::Json<serde_json::Value>)>
{
    let Some(charge_store) = crate::metered_charge_store::global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "error": "metered_charge_store_disabled" })),
        ));
    };
    let now = crate::usage_meter::now_epoch_secs();
    let current_period_start = (now - (now % crate::usage_meter::USAGE_PERIOD_SECONDS)) as i64;
    let due = charge_store
        .uncharged_periods(current_period_start)
        .await
        .map_err(|e| {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": "metered_charge_store_unavailable", "detail": e.to_string() })),
            )
        })?;

    let mut results = Vec::with_capacity(due.len());
    for (tenant_id, period_start) in due {
        match charge_tenant_for_period(&tenant_id, period_start).await {
            Ok(json) => results.push(json.0),
            Err((code, json)) => {
                let mut entry = json.0;
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(
                        "tenant_id".to_string(),
                        serde_json::Value::String(tenant_id),
                    );
                    obj.insert(
                        "period_start".to_string(),
                        serde_json::Value::from(period_start),
                    );
                    obj.insert(
                        "http_status".to_string(),
                        serde_json::Value::from(code.as_u16()),
                    );
                }
                results.push(entry);
            }
        }
    }

    Ok(axum::Json(serde_json::json!({
        "status": "cycle_complete",
        "tenants_considered": results.len(),
        "results": results,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conxian_engine::billing::{
        ENTERPRISE_DISCOUNT_BPS, ENTERPRISE_RELAY_THRESHOLD, RELAY_MESSAGE_COST_CENTS,
        RWA_VERIFICATION_COST_CENTS, SETTLEMENT_OP_COST_CENTS,
    };

    #[test]
    fn metered_cost_matches_the_rate_card() {
        assert_eq!(metered_cost_cents(0, 0, 0), 0);
        // 1 relay ($0.01) + 1 RWA ($0.05) + 1 settlement ($0.10).
        assert_eq!(metered_cost_cents(1, 1, 1), 16);
        assert_eq!(metered_cost_cents(100, 0, 0), 100);
        assert_eq!(metered_cost_cents(0, 10, 0), 50);
        assert_eq!(metered_cost_cents(0, 0, 10), 100);
    }

    #[test]
    fn enterprise_discount_applies_only_to_messages_above_the_threshold() {
        let threshold = ENTERPRISE_RELAY_THRESHOLD;
        let full = threshold * RELAY_MESSAGE_COST_CENTS;

        // Below and at the threshold: list price, so the bill is continuous.
        assert_eq!(
            metered_cost_cents(threshold - 1, 0, 0),
            (threshold - 1) * RELAY_MESSAGE_COST_CENTS
        );
        assert_eq!(metered_cost_cents(threshold, 0, 0), full);

        // Above it: 20% off the marginal messages only.
        let above = 10_000;
        let discounted = above * RELAY_MESSAGE_COST_CENTS * ENTERPRISE_DISCOUNT_BPS / 10_000;
        assert_eq!(
            metered_cost_cents(threshold + above, 0, 0),
            full + above * RELAY_MESSAGE_COST_CENTS - discounted
        );

        // RWA and settlement keep their list rate: the tier is relay volume.
        assert_eq!(
            metered_cost_cents(threshold + above, 10, 10),
            full + above * RELAY_MESSAGE_COST_CENTS - discounted
                + 10 * RWA_VERIFICATION_COST_CENTS
                + 10 * SETTLEMENT_OP_COST_CENTS
        );
    }

    #[test]
    fn usd_to_zar_conversion_rounds_to_the_nearest_cent() {
        // $1.00 at 17.367 ZAR/USD -> R17.37 (1737 ZAR cents).
        assert_eq!(usd_cents_to_zar_cents(100, 17.367), 1737);
        // $0.01 at 17.367 -> R0.17 (17 ZAR cents, rounded from 17.367).
        assert_eq!(usd_cents_to_zar_cents(1, 17.367), 17);
        // Zero stays zero.
        assert_eq!(usd_cents_to_zar_cents(0, 17.367), 0);
    }

    #[test]
    fn price_usage_is_the_product_of_cost_and_fx() {
        let amount = price_usage(1, 1, 1, 17.367);
        assert_eq!(amount.usd_cents, 16);
        assert_eq!(amount.zar_cents, usd_cents_to_zar_cents(16, 17.367));
    }

    #[test]
    fn metered_charge_body_sets_amount_grant_and_customer() {
        let config = crate::paystack_checkout::CheckoutConfig {
            secret_key: "sk_test".into(),
            plan_code: None,
            amount_minor: None,
            callback_url: Some("https://cb.example".into()),
            api_base: "https://api.paystack.co".into(),
        };
        let body = metered_charge_body(&config, "t1", "a@b.co", 1737, "cxn_meter_abc");
        assert_eq!(body["email"], "a@b.co");
        assert_eq!(body["currency"], "ZAR");
        assert_eq!(body["amount"], 1737);
        assert_eq!(body["reference"], "cxn_meter_abc");
        assert_eq!(body["metadata"]["tenant_id"], "t1");
        assert_eq!(body["metadata"]["grant"], "metered");
        assert_eq!(body["callback_url"], "https://cb.example");
        // The metered grant must NOT look like a one-off grant, so the webhook
        // ignores the resulting charge.success rather than minting a key.
        assert_ne!(body["metadata"]["grant"], "oneoff");
    }

    #[test]
    fn metered_reference_is_deterministic_and_unique() {
        let a = metered_reference("t1", 1_000, 0);
        let a_again = metered_reference("t1", 1_000, 0);
        let different_tenant = metered_reference("t2", 1_000, 0);
        let different_period = metered_reference("t1", 2_000, 0);
        let different_attempt = metered_reference("t1", 1_000, 1);
        assert_eq!(a, a_again);
        assert_ne!(a, different_tenant);
        assert_ne!(a, different_period);
        assert_ne!(a, different_attempt);
        // Paystack references are alphanumeric plus `-` and `_`.
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }
}
