//! Metered-usage invoice computation.
//!
//! The `$200/mo` base fee is a Paystack subscription (already billed); this
//! module prices the *usage* on top of it — relay, RWA and settlement — from
//! the persisted counters in `metered_usage`, and converts the USD-cent total
//! to ZAR for the Paystack charge.
//!
//! Pricing constants are the canonical rate card from `conxian_engine::billing`
//! (ADR-009), so this cannot drift from the site or the engine.

use conxian_engine::billing::{
    ENTERPRISE_DISCOUNT_BPS, ENTERPRISE_RELAY_THRESHOLD, RELAY_MESSAGE_COST_CENTS,
    RWA_VERIFICATION_COST_CENTS, SETTLEMENT_OP_COST_CENTS,
};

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
/// Applies the enterprise volume discount to the metered subtotal alone — the
/// base fee is not discounted here because it is billed separately.
pub fn metered_cost_cents(relay: u64, rwa: u64, settlement: u64) -> u64 {
    let subtotal = relay
        .saturating_mul(RELAY_MESSAGE_COST_CENTS)
        .saturating_add(rwa.saturating_mul(RWA_VERIFICATION_COST_CENTS))
        .saturating_add(settlement.saturating_mul(SETTLEMENT_OP_COST_CENTS));
    if relay >= ENTERPRISE_RELAY_THRESHOLD {
        subtotal.saturating_sub(subtotal.saturating_mul(ENTERPRISE_DISCOUNT_BPS) / 10_000)
    } else {
        subtotal
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn enterprise_discount_applies_to_the_metered_subtotal_only() {
        // Just below the threshold: no discount.
        let below = metered_cost_cents(ENTERPRISE_RELAY_THRESHOLD - 1, 0, 0);
        assert_eq!(
            below,
            (ENTERPRISE_RELAY_THRESHOLD - 1) * RELAY_MESSAGE_COST_CENTS
        );
        // At the threshold: 20% off the metered subtotal.
        let at = metered_cost_cents(ENTERPRISE_RELAY_THRESHOLD, 0, 0);
        let full = ENTERPRISE_RELAY_THRESHOLD * RELAY_MESSAGE_COST_CENTS;
        assert_eq!(at, full - full * ENTERPRISE_DISCOUNT_BPS / 10_000);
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
}
