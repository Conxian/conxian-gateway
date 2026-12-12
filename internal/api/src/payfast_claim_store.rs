//! Durable one-time claim records for Payfast hosted checkouts.
//!
//! The gate stores only the SHA-256 hash of the claim token. The ITN marks a
//! claim paid; the browser exchanges the token for a key afterwards. A copied
//! callback URL cannot mint a second key because the row is consumed once.

use sqlx::PgPool;
use std::sync::{Arc, OnceLock};

static GLOBAL: OnceLock<Arc<PayfastClaimStore>> = OnceLock::new();

pub fn set_global(store: Option<Arc<PayfastClaimStore>>) {
    if let Some(store) = store {
        let _ = GLOBAL.set(store);
    }
}

pub fn global() -> Option<Arc<PayfastClaimStore>> {
    GLOBAL.get().cloned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedClaim {
    pub tenant_id: String,
    pub amount_minor: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkPaidOutcome {
    Paid,
    AlreadyPaid,
    /// A different `pf_payment_id` already paid this claim.
    Conflict,
    AmountMismatch,
    NotFound,
}

pub struct PayfastClaimStore {
    pool: PgPool,
}

impl PayfastClaimStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        claim_token_hash: &str,
        tenant_id: &str,
        m_payment_id: &str,
        amount_minor: i64,
        ttl_seconds: i32,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO payfast_claims \
             (claim_token_hash, tenant_id, m_payment_id, amount_minor, expires_at) \
             VALUES ($1, $2, $3, $4, now() + ($5 * interval '1 second'))",
        )
        .bind(claim_token_hash)
        .bind(tenant_id)
        .bind(m_payment_id)
        .bind(amount_minor)
        .bind(ttl_seconds)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create payfast claim: {e}"))?;
        Ok(())
    }

    pub async fn expected(&self, m_payment_id: &str) -> Result<Option<ExpectedClaim>, String> {
        let row: Option<(String, i64)> = sqlx::query_as(
            "SELECT tenant_id, amount_minor FROM payfast_claims \
             WHERE m_payment_id = $1 AND status IN ('pending', 'paid', 'claimed') \
               AND expires_at > now() LIMIT 1",
        )
        .bind(m_payment_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("read payfast claim: {e}"))?;
        Ok(row.map(|(tenant_id, amount_minor)| ExpectedClaim {
            tenant_id,
            amount_minor,
        }))
    }

    /// Marks a claim paid. Idempotent on `pf_payment_id`; a different payment
    /// id for an already-paid claim is a conflict, not a second entitlement.
    pub async fn mark_paid(
        &self,
        m_payment_id: &str,
        pf_payment_id: &str,
        amount_minor: i64,
    ) -> Result<MarkPaidOutcome, String> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("begin payfast claim: {e}"))?;
        let row: Option<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT amount_minor, status, pf_payment_id FROM payfast_claims \
             WHERE m_payment_id = $1 FOR UPDATE",
        )
        .bind(m_payment_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| format!("lock payfast claim: {e}"))?;
        let Some((expected, status, existing_pf)) = row else {
            return Ok(MarkPaidOutcome::NotFound);
        };
        if status == "paid" || status == "claimed" {
            let outcome = if existing_pf.as_deref() == Some(pf_payment_id) {
                MarkPaidOutcome::AlreadyPaid
            } else {
                MarkPaidOutcome::Conflict
            };
            tx.commit()
                .await
                .map_err(|e| format!("commit payfast claim: {e}"))?;
            return Ok(outcome);
        }
        if amount_minor < expected {
            tx.rollback()
                .await
                .map_err(|e| format!("rollback payfast claim: {e}"))?;
            return Ok(MarkPaidOutcome::AmountMismatch);
        }
        let result = sqlx::query(
            "UPDATE payfast_claims SET status = 'paid', pf_payment_id = $2, paid_at = now() \
             WHERE m_payment_id = $1 AND status = 'pending'",
        )
        .bind(m_payment_id)
        .bind(pf_payment_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("mark payfast claim paid: {e}"))?;
        tx.commit()
            .await
            .map_err(|e| format!("commit payfast claim: {e}"))?;
        Ok(if result.rows_affected() == 1 {
            MarkPaidOutcome::Paid
        } else {
            MarkPaidOutcome::AlreadyPaid
        })
    }

    /// Returns the tenant for a paid, unused claim. Pending, expired, and used
    /// rows are deliberately indistinguishable from missing rows.
    pub async fn paid_tenant(
        &self,
        claim_token_hash: &str,
        m_payment_id: &str,
    ) -> Result<Option<String>, String> {
        sqlx::query_scalar(
            "SELECT tenant_id FROM payfast_claims \
             WHERE claim_token_hash = $1 AND m_payment_id = $2 \
               AND status = 'paid' AND expires_at > now() LIMIT 1",
        )
        .bind(claim_token_hash)
        .bind(m_payment_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("read payfast claim: {e}"))
    }

    /// Atomically consumes the claim. Exactly one concurrent caller can win.
    pub async fn mark_claimed(
        &self,
        claim_token_hash: &str,
        m_payment_id: &str,
    ) -> Result<bool, String> {
        let result = sqlx::query(
            "UPDATE payfast_claims SET status = 'claimed', claimed_at = now() \
             WHERE claim_token_hash = $1 AND m_payment_id = $2 \
               AND status = 'paid' AND expires_at > now()",
        )
        .bind(claim_token_hash)
        .bind(m_payment_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("consume payfast claim: {e}"))?;
        Ok(result.rows_affected() == 1)
    }

    /// Releases a claim after a post-consumption failure, so a transient key
    /// mint error does not burn the customer's only claim.
    pub async fn reopen(&self, claim_token_hash: &str) -> Result<(), String> {
        sqlx::query(
            "UPDATE payfast_claims SET status = 'paid', claimed_at = NULL \
             WHERE claim_token_hash = $1 AND status = 'claimed' AND expires_at > now()",
        )
        .bind(claim_token_hash)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("reopen payfast claim: {e}"))?;
        Ok(())
    }
}
