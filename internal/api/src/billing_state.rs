//! Durable billing state for multi-replica gateways.
//!
//! Two invariants must survive a restart and be shared by every replica:
//!   * the per-invoice rate lock written at `subscribe`, and
//!   * the per-invoice activation guard that makes `verify` idempotent.
//!
//! The in-memory backend is the default (single process, tests). The Postgres
//! backend is installed when `DATABASE_URL` is configured (legacy: `MOR_WEBHOOK_DATABASE_URL`), so the
//! `INSERT ... ON CONFLICT DO NOTHING` paths below become the cross-replica
//! arbitration point.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use sqlx::PgPool;

use crate::billing::BillingError;
use crate::credit_ledger::Term;

/// A rate lock captured when a subscription invoice is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLock {
    pub plan_id: String,
    pub monthly_sats: u64,
    pub term: Term,
    pub expires_at: u64,
}

#[async_trait]
pub trait BillingStateStore: Send + Sync {
    /// Persist (or overwrite) the rate lock for an invoice.
    async fn put_lock(&self, invoice_id: &str, lock: RateLock) -> Result<(), BillingError>;
    /// Read the rate lock for an invoice, if any. Expiry is evaluated by the caller.
    async fn get_lock(&self, invoice_id: &str) -> Result<Option<RateLock>, BillingError>;
    /// Remove the rate lock for an invoice.
    async fn delete_lock(&self, invoice_id: &str) -> Result<(), BillingError>;
    /// Atomically reserve an invoice for activation. `true` when this caller won
    /// the reservation, `false` when the invoice was already activated.
    async fn reserve_activation(&self, invoice_id: &str) -> Result<bool, BillingError>;
    /// Release a reservation so a failed grant can be retried.
    async fn release_activation(&self, invoice_id: &str) -> Result<(), BillingError>;
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn term_to_db(term: Term) -> String {
    match term {
        Term::Monthly => "monthly".into(),
        Term::Founding => "founding".into(),
        Term::Annual => "annual".into(),
        Term::Bulk { years } => format!("bulk-{years}y"),
    }
}

fn term_from_db(value: &str) -> Option<Term> {
    match value {
        "monthly" => Some(Term::Monthly),
        "founding" => Some(Term::Founding),
        "annual" => Some(Term::Annual),
        other => other
            .strip_prefix("bulk-")
            .and_then(|rest| rest.strip_suffix('y'))
            .and_then(|n| n.parse::<u8>().ok())
            .map(|years| Term::Bulk { years }),
    }
}

fn poisoned() -> BillingError {
    BillingError::BillingState("billing state lock poisoned".into())
}

/// Process-local state: correct for a single gateway process or tests.
#[derive(Default)]
pub struct InMemoryBillingState {
    locks: Mutex<HashMap<String, RateLock>>,
    activated: Mutex<HashSet<String>>,
}

#[async_trait]
impl BillingStateStore for InMemoryBillingState {
    async fn put_lock(&self, invoice_id: &str, lock: RateLock) -> Result<(), BillingError> {
        self.locks
            .lock()
            .map_err(|_| poisoned())?
            .insert(invoice_id.to_string(), lock);
        Ok(())
    }

    async fn get_lock(&self, invoice_id: &str) -> Result<Option<RateLock>, BillingError> {
        Ok(self
            .locks
            .lock()
            .map_err(|_| poisoned())?
            .get(invoice_id)
            .cloned())
    }

    async fn delete_lock(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.locks
            .lock()
            .map_err(|_| poisoned())?
            .remove(invoice_id);
        Ok(())
    }

    async fn reserve_activation(&self, invoice_id: &str) -> Result<bool, BillingError> {
        Ok(self
            .activated
            .lock()
            .map_err(|_| poisoned())?
            .insert(invoice_id.to_string()))
    }

    async fn release_activation(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.activated
            .lock()
            .map_err(|_| poisoned())?
            .remove(invoice_id);
        Ok(())
    }
}

/// Durable, cross-replica state backed by Postgres.
pub struct PostgresBillingState {
    pool: PgPool,
}

impl PostgresBillingState {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl BillingStateStore for PostgresBillingState {
    async fn put_lock(&self, invoice_id: &str, lock: RateLock) -> Result<(), BillingError> {
        sqlx::query(
            "INSERT INTO billing_rate_locks (invoice_id, plan_id, monthly_sats, term, expires_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (invoice_id) DO UPDATE SET \
               plan_id = EXCLUDED.plan_id, monthly_sats = EXCLUDED.monthly_sats, \
               term = EXCLUDED.term, expires_at = EXCLUDED.expires_at",
        )
        .bind(invoice_id)
        .bind(&lock.plan_id)
        .bind(lock.monthly_sats as i64)
        .bind(term_to_db(lock.term))
        .bind(lock.expires_at as i64)
        .execute(&self.pool)
        .await
        .map_err(|e| BillingError::BillingState(e.to_string()))?;
        Ok(())
    }

    async fn get_lock(&self, invoice_id: &str) -> Result<Option<RateLock>, BillingError> {
        let row = sqlx::query_as::<_, (String, i64, String, i64)>(
            "SELECT plan_id, monthly_sats, term, expires_at \
             FROM billing_rate_locks WHERE invoice_id = $1",
        )
        .bind(invoice_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| BillingError::BillingState(e.to_string()))?;
        Ok(row.and_then(|(plan_id, monthly_sats, term, expires_at)| {
            term_from_db(&term).map(|term| RateLock {
                plan_id,
                monthly_sats: monthly_sats.max(0) as u64,
                term,
                expires_at: expires_at.max(0) as u64,
            })
        }))
    }

    async fn delete_lock(&self, invoice_id: &str) -> Result<(), BillingError> {
        sqlx::query("DELETE FROM billing_rate_locks WHERE invoice_id = $1")
            .bind(invoice_id)
            .execute(&self.pool)
            .await
            .map_err(|e| BillingError::BillingState(e.to_string()))?;
        Ok(())
    }

    async fn reserve_activation(&self, invoice_id: &str) -> Result<bool, BillingError> {
        let result = sqlx::query(
            "INSERT INTO billing_activations (invoice_id, activated_at) VALUES ($1, $2) \
             ON CONFLICT (invoice_id) DO NOTHING",
        )
        .bind(invoice_id)
        .bind(now_secs() as i64)
        .execute(&self.pool)
        .await
        .map_err(|e| BillingError::BillingState(e.to_string()))?;
        Ok(result.rows_affected() == 1)
    }

    async fn release_activation(&self, invoice_id: &str) -> Result<(), BillingError> {
        sqlx::query("DELETE FROM billing_activations WHERE invoice_id = $1")
            .bind(invoice_id)
            .execute(&self.pool)
            .await
            .map_err(|e| BillingError::BillingState(e.to_string()))?;
        Ok(())
    }
}

static GLOBAL: OnceLock<Arc<dyn BillingStateStore>> = OnceLock::new();

/// Install the process-wide durable store. Called once at startup after the
/// billing-state tables exist.
pub fn set_global(store: Arc<dyn BillingStateStore>) {
    let _ = GLOBAL.set(store);
}

/// The installed store, or `None` when running single-process/in-memory.
pub fn global() -> Option<Arc<dyn BillingStateStore>> {
    GLOBAL.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credit_ledger::Term;

    #[test]
    fn term_round_trips_through_db_encoding() {
        for term in [
            Term::Monthly,
            Term::Founding,
            Term::Annual,
            Term::Bulk { years: 2 },
            Term::Bulk { years: 3 },
        ] {
            assert_eq!(term_from_db(&term_to_db(term)), Some(term));
        }
        assert_eq!(term_from_db("nonsense"), None);
    }

    #[tokio::test]
    async fn in_memory_activation_is_exclusive_and_releasable() {
        let store = InMemoryBillingState::default();
        assert!(store.reserve_activation("inv").await.unwrap());
        assert!(!store.reserve_activation("inv").await.unwrap());
        store.release_activation("inv").await.unwrap();
        assert!(store.reserve_activation("inv").await.unwrap());
    }

    #[tokio::test]
    async fn in_memory_lock_put_get_delete() {
        let store = InMemoryBillingState::default();
        let lock = RateLock {
            plan_id: "business".into(),
            monthly_sats: 100_000,
            term: Term::Annual,
            expires_at: 42,
        };
        store.put_lock("inv", lock.clone()).await.unwrap();
        assert_eq!(store.get_lock("inv").await.unwrap(), Some(lock));
        store.delete_lock("inv").await.unwrap();
        assert_eq!(store.get_lock("inv").await.unwrap(), None);
    }
}
