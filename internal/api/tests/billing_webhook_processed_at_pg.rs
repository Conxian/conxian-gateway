//! Convergence test for `migrations/0004_billing_webhook_events_processed_at.sql`.
//!
//! 0001 creates `billing_webhook_events` with `processed_at ... DEFAULT now()`,
//! but `CREATE TABLE IF NOT EXISTS` is a no-op on a table that predates the
//! column. This test builds that legacy shape, applies 0004, and proves the
//! column, default, backfill and NOT NULL constraint converge. It is `#[ignore]`
//! by default and requires `MOR_WEBHOOK_TEST_DATABASE_URL`.

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const MIGRATION: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../migrations/0004_billing_webhook_events_processed_at.sql"
));

async fn fixture_pool() -> PgPool {
    let url = std::env::var("MOR_WEBHOOK_TEST_DATABASE_URL").unwrap_or_else(|_| {
        panic!("MOR_WEBHOOK_TEST_DATABASE_URL must select a disposable test database")
    });
    assert!(
        !url.contains("sslmode=require") || url.contains("localhost") || url.contains("127.0.0.1"),
        "refusing to run destructive conformance against a non-local database"
    );
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to disposable test database");
    sqlx::raw_sql("DROP TABLE IF EXISTS billing_webhook_events;")
        .execute(&pool)
        .await
        .expect("drop prior test table");
    // Legacy shape: the column is absent entirely.
    sqlx::raw_sql(
        "CREATE TABLE billing_webhook_events (
            id TEXT PRIMARY KEY,
            event_type TEXT NOT NULL,
            tenant_id TEXT,
            payload JSONB NOT NULL
        );",
    )
    .execute(&pool)
    .await
    .expect("create legacy table");
    sqlx::raw_sql(
        "INSERT INTO billing_webhook_events (id, event_type, tenant_id, payload)
         VALUES ('legacy-1', 'subscription.created', 'tenant-1', '{}'::jsonb);",
    )
    .execute(&pool)
    .await
    .expect("insert legacy row");
    pool
}

#[tokio::test]
#[ignore = "requires MOR_WEBHOOK_TEST_DATABASE_URL and a PostgreSQL fixture"]
async fn processed_at_converges_a_legacy_table() {
    let pool = fixture_pool().await;

    sqlx::raw_sql(MIGRATION)
        .execute(&pool)
        .await
        .expect("apply 0004");

    // Column exists and is NOT NULL.
    let not_null: bool = sqlx::query_scalar(
        "SELECT attnotnull FROM pg_attribute
         WHERE attrelid = 'billing_webhook_events'::regclass AND attname = 'processed_at'",
    )
    .fetch_one(&pool)
    .await
    .expect("read attribute");
    assert!(not_null, "processed_at must be NOT NULL after 0004");

    // The default is now().
    let default_expr: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_expr(adbin, adrelid) FROM pg_attrdef
         WHERE adrelid = 'billing_webhook_events'::regclass
           AND adnum = (SELECT attnum FROM pg_attribute
                        WHERE attrelid = 'billing_webhook_events'::regclass
                          AND attname = 'processed_at')",
    )
    .fetch_optional(&pool)
    .await
    .expect("read default");
    assert!(
        default_expr.as_deref().unwrap_or("").contains("now()"),
        "default must be now()"
    );

    // The pre-existing row was backfilled, not left null.
    let legacy_filled: bool = sqlx::query_scalar(
        "SELECT processed_at IS NOT NULL FROM billing_webhook_events WHERE id = 'legacy-1'",
    )
    .fetch_one(&pool)
    .await
    .expect("read legacy row");
    assert!(legacy_filled, "legacy row must be backfilled");

    // A new insert omits the column and the default fires.
    sqlx::raw_sql(
        "INSERT INTO billing_webhook_events (id, event_type, tenant_id, payload)
         VALUES ('new-1', 'subscription.updated', 'tenant-1', '{}'::jsonb);",
    )
    .execute(&pool)
    .await
    .expect("insert new row");
    let new_filled: bool = sqlx::query_scalar(
        "SELECT processed_at IS NOT NULL FROM billing_webhook_events WHERE id = 'new-1'",
    )
    .fetch_one(&pool)
    .await
    .expect("read new row");
    assert!(new_filled, "default must populate processed_at");

    // Idempotent: applying again is a no-op.
    sqlx::raw_sql(MIGRATION)
        .execute(&pool)
        .await
        .expect("0004 must be idempotent");
}
