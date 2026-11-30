//! Maps a gateway tenant to the Paystack customer that pays its metered-usage
//! invoice.
//!
//! Populated from the `subscription.create` webhook (`data.customer`); read by
//! the period-end charge so a tenant can be billed automatically without a
//! human re-supplying the customer.

use std::sync::{Arc, OnceLock};

use sqlx::PgPool;

pub struct TenantCustomerStore {
    pool: PgPool,
}

impl TenantCustomerStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Upsert the customer mapping. `None` columns preserve any previously
    /// stored value so a partial webhook never erases the known customer.
    pub async fn capture(
        &self,
        tenant_id: &str,
        customer_code: Option<&str>,
        customer_email: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO tenant_customers (tenant_id, customer_code, customer_email) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (tenant_id) DO UPDATE SET \
               customer_code = COALESCE(EXCLUDED.customer_code, tenant_customers.customer_code), \
               customer_email = COALESCE(EXCLUDED.customer_email, tenant_customers.customer_email)",
        )
        .bind(tenant_id)
        .bind(customer_code)
        .bind(customer_email)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    pub async fn get(
        &self,
        tenant_id: &str,
    ) -> Result<Option<(Option<String>, Option<String>)>, sqlx::Error> {
        sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT customer_code, customer_email FROM tenant_customers WHERE tenant_id = $1",
        )
        .bind(tenant_id)
        .fetch_optional(&self.pool)
        .await
    }
}

static STORE: OnceLock<Option<Arc<TenantCustomerStore>>> = OnceLock::new();

/// Install the process-wide store, or `None` to disable the mapping.
pub fn set_global(store: Option<Arc<TenantCustomerStore>>) {
    let _ = STORE.set(store);
}

pub fn global() -> Option<&'static Arc<TenantCustomerStore>> {
    STORE.get_or_init(|| None).as_ref()
}
