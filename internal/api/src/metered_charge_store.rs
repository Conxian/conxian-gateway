//! Durable record of initiated metered charges, keyed by `(tenant, period)`.
//!
//! This is the idempotency layer for period-end billing: a charge is initiated
//! at most once per `(tenant, period)`. `already_charged` short-circuits a
//! re-run, and `record` is `INSERT ... ON CONFLICT DO NOTHING`, so two racing
//! gateways can only ever insert one row. The deterministic Paystack reference
//! is the provider-side backstop for the same invariant.

use std::sync::{Arc, OnceLock};

use sqlx::PgPool;

pub struct MeteredChargeStore {
    pool: PgPool,
}

impl MeteredChargeStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// True when a charge for `(tenant, period)` has already been initiated
    /// (i.e. a non-empty provider reference is on file).
    pub async fn already_charged(
        &self,
        tenant_id: &str,
        period_start: i64,
    ) -> Result<bool, sqlx::Error> {
        let reference: Option<String> = sqlx::query_scalar(
            "SELECT reference FROM metered_charges \
             WHERE tenant_id = $1 AND period_start = $2 AND reference <> ''",
        )
        .bind(tenant_id)
        .bind(period_start)
        .fetch_optional(&self.pool)
        .await?;
        Ok(reference.is_some())
    }

    /// Record a successfully initiated charge. Returns `false` when the
    /// `(tenant, period)` key already exists (nothing was overwritten).
    pub async fn record(
        &self,
        tenant_id: &str,
        period_start: i64,
        reference: &str,
        authorization_url: &str,
        status: &str,
        created_at: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO metered_charges \
             (tenant_id, period_start, reference, authorization_url, status, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (tenant_id, period_start) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(period_start)
        .bind(reference)
        .bind(authorization_url)
        .bind(status)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Every `(tenant, period)` with recorded usage in a *complete* period
    /// (strictly before `current_period_start`) that has not yet been charged.
    /// The charge cycle iterates this and charges each — idempotent because a
    /// successful charge inserts a row that removes the pair from this result.
    pub async fn uncharged_periods(
        &self,
        current_period_start: i64,
    ) -> Result<Vec<(String, i64)>, sqlx::Error> {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT m.tenant_id, m.period_start \
             FROM metered_usage m \
             WHERE m.period_start < $1 \
               AND NOT EXISTS (SELECT 1 FROM metered_charges c \
                               WHERE c.tenant_id = m.tenant_id \
                                 AND c.period_start = m.period_start)",
        )
        .bind(current_period_start)
        .fetch_all(&self.pool)
        .await
    }
}

static STORE: OnceLock<Option<Arc<MeteredChargeStore>>> = OnceLock::new();

/// Install the process-wide charge store, or `None` to disable idempotency.
pub fn set_global(store: Option<Arc<MeteredChargeStore>>) {
    let _ = STORE.set(store);
}

pub fn global() -> Option<&'static Arc<MeteredChargeStore>> {
    STORE.get_or_init(|| None).as_ref()
}
