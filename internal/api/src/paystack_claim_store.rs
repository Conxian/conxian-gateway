//! Durable one-time claim records for hosted card checkouts.
//!
//! The gate stores only the SHA-256 hash of the claim token. A successful
//! claim marks the row used so a copied callback URL cannot mint a second key.

use sqlx::PgPool;
use std::sync::{Arc, OnceLock};

static GLOBAL: OnceLock<Arc<PaystackClaimStore>> = OnceLock::new();

pub fn set_global(store: Option<Arc<PaystackClaimStore>>) {
    if let Some(store) = store {
        let _ = GLOBAL.set(store);
    }
}

pub fn global() -> Option<Arc<PaystackClaimStore>> {
    GLOBAL.get().cloned()
}

pub struct PaystackClaimStore {
    pool: PgPool,
}

impl PaystackClaimStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        claim_token_hash: &str,
        tenant_id: &str,
        reference: &str,
        ttl_seconds: i32,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO paystack_claims \
             (claim_token_hash, tenant_id, reference, expires_at) \
             VALUES ($1, $2, $3, now() + ($4 * interval '1 second'))",
        )
        .bind(claim_token_hash)
        .bind(tenant_id)
        .bind(reference)
        .bind(ttl_seconds)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create card claim: {e}"))?;
        Ok(())
    }

    /// Returns the tenant for a live, unused claim. Expired or used rows are
    /// deliberately indistinguishable from missing rows.
    pub async fn pending(
        &self,
        claim_token_hash: &str,
        reference: &str,
    ) -> Result<Option<String>, String> {
        sqlx::query_scalar(
            "SELECT tenant_id FROM paystack_claims \
             WHERE claim_token_hash = $1 AND reference = $2 \
               AND status = 'pending' AND expires_at > now() LIMIT 1",
        )
        .bind(claim_token_hash)
        .bind(reference)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("read card claim: {e}"))
    }

    /// Atomically consumes the claim. Exactly one concurrent caller can win.
    pub async fn mark_claimed(
        &self,
        claim_token_hash: &str,
        reference: &str,
    ) -> Result<bool, String> {
        let result = sqlx::query(
            "UPDATE paystack_claims SET status = 'claimed', claimed_at = now() \
             WHERE claim_token_hash = $1 AND reference = $2 \
               AND status = 'pending' AND expires_at > now()",
        )
        .bind(claim_token_hash)
        .bind(reference)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("consume card claim: {e}"))?;
        Ok(result.rows_affected() == 1)
    }

    /// Releases a claim after a post-consumption failure, so a transient key
    /// mint error does not burn the customer's only claim.
    pub async fn reopen(&self, claim_token_hash: &str) -> Result<(), String> {
        sqlx::query(
            "UPDATE paystack_claims SET status = 'pending', claimed_at = NULL \
             WHERE claim_token_hash = $1 AND status = 'claimed' AND expires_at > now()",
        )
        .bind(claim_token_hash)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("reopen card claim: {e}"))?;
        Ok(())
    }
}
