//! Durable store for per-tenant metered-usage counters.
//!
//! The in-memory meter (`usage_meter`) is a live cache that resets on restart;
//! this store is the authoritative, Postgres-backed count the period-end
//! invoice reads. Counters are incremented atomically (`ON CONFLICT ... DO
//! UPDATE ... + EXCLUDED`), so a concurrent flush cannot lose an update.

use std::sync::{Arc, OnceLock};

use sqlx::PgPool;

/// A row's accumulated counters for one tenant in one period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MeteredUsageRow {
    pub relay_messages: i64,
    pub rwa_verifications: i64,
    pub settlement_ops: i64,
}

pub struct MeteredUsageStore {
    pool: PgPool,
}

impl MeteredUsageStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Atomically add the given deltas to one `(tenant, period)` row.
    pub async fn increment(
        &self,
        tenant_id: &str,
        period_start: i64,
        relay: i64,
        rwa: i64,
        settlement: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO metered_usage \
             (tenant_id, period_start, relay_messages, rwa_verifications, settlement_ops) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (tenant_id, period_start) DO UPDATE SET \
               relay_messages = metered_usage.relay_messages + EXCLUDED.relay_messages, \
               rwa_verifications = metered_usage.rwa_verifications + EXCLUDED.rwa_verifications, \
               settlement_ops = metered_usage.settlement_ops + EXCLUDED.settlement_ops",
        )
        .bind(tenant_id)
        .bind(period_start)
        .bind(relay)
        .bind(rwa)
        .bind(settlement)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// Read the persisted row, or `None` when nothing has been recorded yet.
    pub async fn read(
        &self,
        tenant_id: &str,
        period_start: i64,
    ) -> Result<Option<MeteredUsageRow>, sqlx::Error> {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT relay_messages, rwa_verifications, settlement_ops \
             FROM metered_usage WHERE tenant_id = $1 AND period_start = $2",
        )
        .bind(tenant_id)
        .bind(period_start)
        .fetch_optional(&self.pool)
        .await
        .map(|opt| {
            opt.map(|(relay, rwa, settlement)| MeteredUsageRow {
                relay_messages: relay,
                rwa_verifications: rwa,
                settlement_ops: settlement,
            })
        })
    }
}

static STORE: OnceLock<Option<Arc<MeteredUsageStore>>> = OnceLock::new();

/// Install the process-wide store, or `None` to disable persistence.
///
/// Mirrors `usage_meter::global`: persistence is opt-in (gated on a durable
/// database being configured), so an unconfigured gateway never half-persists.
pub fn set_global(store: Option<Arc<MeteredUsageStore>>) {
    let _ = STORE.set(store);
}

pub fn global() -> Option<&'static Arc<MeteredUsageStore>> {
    STORE.get_or_init(|| None).as_ref()
}
