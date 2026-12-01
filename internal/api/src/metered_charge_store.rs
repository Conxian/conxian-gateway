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

    /// True when a charge for `(tenant, period)` has already been initiated and
    /// is not known to have failed (i.e. a non-empty provider reference is on
    /// file and its status is still `initiated` or has resolved to `paid`). A
    /// `failed` charge is retryable and therefore not "already charged".
    pub async fn already_charged(
        &self,
        tenant_id: &str,
        period_start: i64,
    ) -> Result<bool, sqlx::Error> {
        let reference: Option<String> = sqlx::query_scalar(
            "SELECT reference FROM metered_charges \
             WHERE tenant_id = $1 AND period_start = $2 AND reference <> '' \
               AND status IN ('paid', 'initiated')",
        )
        .bind(tenant_id)
        .bind(period_start)
        .fetch_optional(&self.pool)
        .await?;
        Ok(reference.is_some())
    }

    /// Full charge state for a `(tenant, period)` as `(reference, status, attempt)`.
    ///
    /// The charge cycle reads this to decide whether a period is still
    /// `initiated`/`paid` (skip) or `failed`/absent (re-attempt with the next
    /// attempt number).
    pub async fn get_state(
        &self,
        tenant_id: &str,
        period_start: i64,
    ) -> Result<Option<(String, String, i32)>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, i32)>(
            "SELECT reference, status, attempt FROM metered_charges \
             WHERE tenant_id = $1 AND period_start = $2",
        )
        .bind(tenant_id)
        .bind(period_start)
        .fetch_optional(&self.pool)
        .await
    }

    /// Record a successfully initiated charge. Returns `false` when the
    /// `(tenant, period)` key already exists (nothing was overwritten).
    #[allow(clippy::too_many_arguments)]
    pub async fn record(
        &self,
        tenant_id: &str,
        period_start: i64,
        reference: &str,
        authorization_url: &str,
        status: &str,
        attempt: i32,
        created_at: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO metered_charges \
             (tenant_id, period_start, reference, authorization_url, status, attempt, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (tenant_id, period_start) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(period_start)
        .bind(reference)
        .bind(authorization_url)
        .bind(status)
        .bind(attempt)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Re-attempt a failed charge: overwrite the provider reference with the next
    /// attempt's deterministic reference and reset the status to `initiated`.
    /// Guarded by `status <> 'paid'` so a settled charge is never clobbered by a
    /// racing re-run.
    pub async fn reinitiate(
        &self,
        tenant_id: &str,
        period_start: i64,
        reference: &str,
        authorization_url: &str,
        attempt: i32,
        created_at: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE metered_charges \
             SET reference = $3, authorization_url = $4, status = 'initiated', \
                 attempt = $5, created_at = $6 \
             WHERE tenant_id = $1 AND period_start = $2 AND status <> 'paid'",
        )
        .bind(tenant_id)
        .bind(period_start)
        .bind(reference)
        .bind(authorization_url)
        .bind(attempt)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Reconcile a charge to its final provider outcome (`paid` or `failed`).
    pub async fn mark_status(
        &self,
        tenant_id: &str,
        period_start: i64,
        status: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE metered_charges SET status = $3 WHERE tenant_id = $1 AND period_start = $2",
        )
        .bind(tenant_id)
        .bind(period_start)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Resolve a provider reference back to the `(tenant, period)` it was
    /// initiated for. Returns `None` for references we never issued (e.g. a
    /// non-metered transaction or an unrelated webhook).
    pub async fn find_by_reference(
        &self,
        reference: &str,
    ) -> Result<Option<(String, i64)>, sqlx::Error> {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT tenant_id, period_start FROM metered_charges WHERE reference = $1",
        )
        .bind(reference)
        .fetch_optional(&self.pool)
        .await
    }

    /// Every `(tenant, period)` with recorded usage in a *complete* period
    /// (strictly before `current_period_start`) whose charge has not resolved to
    /// `paid` and is not still `initiated`. A `failed` charge is retryable, so
    /// its period reappears here and is re-attempted on the next cycle — the
    /// dunning loop.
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
                                 AND c.period_start = m.period_start \
                                 AND c.status IN ('paid', 'initiated'))",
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
