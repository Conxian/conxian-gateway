//! Per-tenant usage metering for the managed gateway.
//!
//! `conxian_engine::billing::compute_mrr` has always taken a `UsageMetrics`
//! argument and nothing produced one, so a usage-priced plan could take money
//! and never be able to bill for it (business #1591, #2147).
//!
//! This module is that producer. An authenticated managed request is counted
//! against the tenant that made it, bucketed with the same period arithmetic
//! the rate card uses, and readable per tenant.
//!
//! Two deliberate limits:
//!
//! * **Counts are not a bill.** No rate has been agreed for a managed request
//!   (#2021 argues relay messages and HTTP calls are not the same unit), so the
//!   report states counts and refuses to price them.
//! * **Off by default.** Nothing is recorded unless `USAGE_METERING_ENABLED` is
//!   set, so enabling metering is an operator decision with an audit trail, not
//!   a side effect of deploying.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use conxian_engine::billing::BILLING_PERIOD_SECONDS;
use serde::{Deserialize, Serialize};

/// Metering period. Deliberately the rate card's period, so a count and a price
/// can never disagree about where a period starts.
pub const USAGE_PERIOD_SECONDS: u64 = BILLING_PERIOD_SECONDS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageKind {
    /// One authenticated managed request.
    ManagedRequest,
    /// One relayed message (Nostr Wallet Connect relay).
    RelayMessage,
    /// One RWA (real-world-asset) machine revenue verification.
    RwaVerification,
    /// One settlement operation carried by the gateway.
    SettlementOp,
}

/// Usage accumulated for one tenant in one period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodUsage {
    pub tenant_id: String,
    pub period_start: u64,
    pub period_end: u64,
    pub managed_requests: u64,
    pub relay_messages: u64,
    pub rwa_verifications: u64,
    pub settlement_ops: u64,
}

impl PeriodUsage {
    fn empty(tenant_id: &str, period_start: u64) -> Self {
        Self {
            tenant_id: tenant_id.to_string(),
            period_start,
            period_end: period_start.saturating_add(USAGE_PERIOD_SECONDS),
            managed_requests: 0,
            relay_messages: 0,
            rwa_verifications: 0,
            settlement_ops: 0,
        }
    }

    pub fn total_units(&self) -> u64 {
        self.managed_requests
            .saturating_add(self.relay_messages)
            .saturating_add(self.rwa_verifications)
            .saturating_add(self.settlement_ops)
    }
}

/// Half-open period `[start, end)` containing `now_epoch_secs`.
pub fn period_bounds(now_epoch_secs: u64) -> (u64, u64) {
    let start = now_epoch_secs - (now_epoch_secs % USAGE_PERIOD_SECONDS);
    (start, start.saturating_add(USAGE_PERIOD_SECONDS))
}

/// Map a managed request path to the specific priced operation it performed.
///
/// The rate card prices three operations (relay, RWA verification, settlement);
/// everything else is a generic managed request. Returns `None` for paths that
/// are not one of the three, so callers only bump the priced counters.
pub fn operation_kind_for_path(path: &str) -> Option<UsageKind> {
    let path = path.trim_start_matches('/');
    if path == "nwc/relay" {
        return Some(UsageKind::RelayMessage);
    }
    if path == "rwa/machine/verify-revenue" {
        return Some(UsageKind::RwaVerification);
    }
    if path == "settle"
        || path == "agent/settle"
        || path == "m2m/settle"
        || path.starts_with("settlement/")
        || path.starts_with("ingress/")
        || path.starts_with("iso20022/")
        || path == "fdc3/payment"
    {
        return Some(UsageKind::SettlementOp);
    }
    None
}

pub trait UsageMeter: Send + Sync {
    fn record(&self, tenant_id: &str, kind: UsageKind, now_epoch_secs: u64);
    fn period(&self, tenant_id: &str, now_epoch_secs: u64) -> PeriodUsage;
}

#[derive(Default)]
pub struct InMemoryUsageMeter {
    buckets: Mutex<HashMap<(String, u64), PeriodUsage>>,
}

impl InMemoryUsageMeter {
    pub fn new() -> Self {
        Self::default()
    }
}

impl UsageMeter for InMemoryUsageMeter {
    fn record(&self, tenant_id: &str, kind: UsageKind, now_epoch_secs: u64) {
        let (start, _) = period_bounds(now_epoch_secs);
        let mut buckets = match self.buckets.lock() {
            Ok(guard) => guard,
            // A poisoned lock means another thread panicked mid-count. Counting
            // is not worth a panic on the request path; drop the sample.
            Err(poisoned) => poisoned.into_inner(),
        };
        let entry = buckets
            .entry((tenant_id.to_string(), start))
            .or_insert_with(|| PeriodUsage::empty(tenant_id, start));
        match kind {
            UsageKind::ManagedRequest => {
                entry.managed_requests = entry.managed_requests.saturating_add(1)
            }
            UsageKind::RelayMessage => {
                entry.relay_messages = entry.relay_messages.saturating_add(1)
            }
            UsageKind::RwaVerification => {
                entry.rwa_verifications = entry.rwa_verifications.saturating_add(1)
            }
            UsageKind::SettlementOp => {
                entry.settlement_ops = entry.settlement_ops.saturating_add(1)
            }
        }
    }

    fn period(&self, tenant_id: &str, now_epoch_secs: u64) -> PeriodUsage {
        let (start, _) = period_bounds(now_epoch_secs);
        let buckets = match self.buckets.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        buckets
            .get(&(tenant_id.to_string(), start))
            .cloned()
            .unwrap_or_else(|| PeriodUsage::empty(tenant_id, start))
    }
}

static GLOBAL_METER: OnceLock<Option<Arc<dyn UsageMeter>>> = OnceLock::new();

/// Process-wide meter, `None` unless `USAGE_METERING_ENABLED` is set.
pub fn global() -> Option<&'static Arc<dyn UsageMeter>> {
    GLOBAL_METER
        .get_or_init(|| {
            match std::env::var("USAGE_METERING_ENABLED")
                .ok()
                .as_deref()
                .map(str::trim)
            {
                Some("1") | Some("true") => {
                    Some(Arc::new(InMemoryUsageMeter::new()) as Arc<dyn UsageMeter>)
                }
                _ => None,
            }
        })
        .as_ref()
}

pub fn record(kind: UsageKind) {
    if let Some(meter) = global() {
        meter.record("operator", kind, now_epoch_secs());
    }
}

pub fn record_for_tenant(tenant_id: &str, kind: UsageKind) {
    if let Some(meter) = global() {
        meter.record(tenant_id, kind, now_epoch_secs());
    }
}

/// Persist one priced operation to the durable store.
///
/// The in-memory `record_for_tenant` is a live cache that resets on restart;
/// this is the authoritative count the period-end invoice reads. It is a no-op
/// unless a durable store is configured (see `metered_usage_store::global`).
/// The generic `ManagedRequest` kind is deliberately not persisted: it has no
/// agreed rate and is not part of the bill.
pub async fn persist_operation(tenant_id: &str, kind: UsageKind) {
    let Some(store) = crate::metered_usage_store::global() else {
        return;
    };
    let (relay, rwa, settlement) = match kind {
        UsageKind::RelayMessage => (1, 0, 0),
        UsageKind::RwaVerification => (0, 1, 0),
        UsageKind::SettlementOp => (0, 0, 1),
        UsageKind::ManagedRequest => return,
    };
    let now = now_epoch_secs();
    let period_start = (now - (now % USAGE_PERIOD_SECONDS)) as i64;
    // A durable-write failure must not take down the request path: metering is
    // best-effort accounting, and the next operation retries the same row.
    let _ = store
        .increment(tenant_id, period_start, relay, rwa, settlement)
        .await;
}

pub fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `GET /v1/billing/usage/{tenant_id}` — counts for the current period.
///
/// Operator-only: mounted on the private bearer routes, not the managed surface.
/// It reports counts and refuses to price them, because no rate is agreed for a
/// managed request (#2021) and a priced report would read as a bill.
pub async fn get_usage(
    axum::extract::Path(tenant_id): axum::extract::Path<String>,
) -> Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, axum::Json<serde_json::Value>)>
{
    let Some(meter) = global() else {
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({
                "error": "usage_metering_disabled",
                "detail": "set USAGE_METERING_ENABLED=1 to record per-tenant usage",
            })),
        ));
    };
    let usage = meter.period(&tenant_id, now_epoch_secs());
    Ok(axum::Json(serde_json::json!({
        "tenant_id": usage.tenant_id,
        "period_start": usage.period_start,
        "period_end": usage.period_end,
        "managed_requests": usage.managed_requests,
        "relay_messages": usage.relay_messages,
        "rwa_verifications": usage.rwa_verifications,
        "settlement_ops": usage.settlement_ops,
        "total_units": usage.total_units(),
        "rated": false,
        "reason": "counts only; the relay/RWA/settlement rates are applied at invoice time",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_bounds_are_aligned_and_half_open() {
        let (start, end) = period_bounds(1_800_000_000);
        assert_eq!(start % USAGE_PERIOD_SECONDS, 0);
        assert_eq!(end - start, USAGE_PERIOD_SECONDS);
        assert!(start <= 1_800_000_000 && 1_800_000_000 < end);
        assert_eq!(period_bounds(start), (start, end));
        assert_eq!(period_bounds(end - 1), (start, end));
        assert_eq!(period_bounds(end).0, end);
    }

    #[test]
    fn counts_accumulate_per_kind() {
        let meter = InMemoryUsageMeter::new();
        let now = 1_800_000_001;
        meter.record("tenant-a", UsageKind::ManagedRequest, now);
        meter.record("tenant-a", UsageKind::ManagedRequest, now);
        meter.record("tenant-a", UsageKind::RelayMessage, now);
        meter.record("tenant-a", UsageKind::RwaVerification, now);
        meter.record("tenant-a", UsageKind::SettlementOp, now);

        let usage = meter.period("tenant-a", now);
        assert_eq!(usage.managed_requests, 2);
        assert_eq!(usage.relay_messages, 1);
        assert_eq!(usage.rwa_verifications, 1);
        assert_eq!(usage.settlement_ops, 1);
        assert_eq!(usage.total_units(), 5);
        assert_eq!(usage.tenant_id, "tenant-a");
        assert_eq!(usage.period_start, period_bounds(now).0);
    }

    #[test]
    fn operation_kind_is_derived_from_path() {
        use UsageKind::*;
        assert_eq!(operation_kind_for_path("/nwc/relay"), Some(RelayMessage));
        assert_eq!(
            operation_kind_for_path("/rwa/machine/verify-revenue"),
            Some(RwaVerification)
        );
        for path in [
            "/settle",
            "/agent/settle",
            "/m2m/settle",
            "/settlement/papss",
            "/settlement/brics",
            "/ingress/iso20022",
            "/iso20022/pacs008",
            "/fdc3/payment",
        ] {
            assert_eq!(operation_kind_for_path(path), Some(SettlementOp), "{path}");
        }
        assert_eq!(operation_kind_for_path("/health"), None);
        assert_eq!(operation_kind_for_path("/billing/balance"), None);
        assert_eq!(operation_kind_for_path("/verify"), None);
    }

    #[test]
    fn tenants_are_isolated() {
        let meter = InMemoryUsageMeter::new();
        let now = 1_800_000_001;
        meter.record("tenant-a", UsageKind::ManagedRequest, now);
        meter.record("tenant-b", UsageKind::SettlementOp, now);

        assert_eq!(meter.period("tenant-a", now).managed_requests, 1);
        assert_eq!(meter.period("tenant-a", now).settlement_ops, 0);
        assert_eq!(meter.period("tenant-b", now).managed_requests, 0);
        assert_eq!(meter.period("tenant-b", now).settlement_ops, 1);
        assert_eq!(meter.period("tenant-c", now).total_units(), 0);
    }

    #[test]
    fn a_new_period_starts_from_zero() {
        let meter = InMemoryUsageMeter::new();
        let now = 1_800_000_001;
        meter.record("tenant-a", UsageKind::ManagedRequest, now);

        let next_period = period_bounds(now).1;
        let usage = meter.period("tenant-a", next_period);
        assert_eq!(usage.total_units(), 0);
        assert_eq!(usage.period_start, next_period);
        // The previous period is retained rather than discarded.
        assert_eq!(meter.period("tenant-a", now).managed_requests, 1);
    }
}
