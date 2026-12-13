//! Per-tenant fixed-window rate limiting for the Managed SaaS Gateway surface.
//!
//! A [`RateLimiter`] wraps a pluggable [`RateLimitBackend`]. The default backend
//! is process-local (a short `Mutex` critical section). A shared backend is used
//! when `RATE_LIMIT_BACKEND` selects `redis`/`keydb`/`shared` and `REDIS_URL` (or
//! `KEYDB_URL`) is configured; the Redis/KeyDB backend keeps one atomic counter
//! per tenant per window across replicas. When a shared backend is requested but
//! not configured, or the backend errors, the limiter fails closed (denies)
//! rather than silently multiplying the budget across replicas.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use tokio::sync::OnceCell;

/// One rate-limit decision backend. `check` records one request for `key` and
/// returns `true` when it is within budget, `false` when the key is over budget
/// or the backend cannot answer (fail closed).
#[async_trait]
pub trait RateLimitBackend: Send + Sync {
    async fn check(&self, key: &str) -> bool;
}

/// Process-local fixed-window backend. Correct for a single replica.
pub struct InProcessBackend {
    inner: Mutex<State>,
    limit: u32,
    window: Duration,
}

struct State {
    windows: HashMap<String, Window>,
}

struct Window {
    reset_at: Instant,
    count: u32,
}

impl InProcessBackend {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            inner: Mutex::new(State {
                windows: HashMap::new(),
            }),
            limit,
            window,
        }
    }
}

#[async_trait]
impl RateLimitBackend for InProcessBackend {
    async fn check(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let w = state
            .windows
            .entry(key.to_string())
            .or_insert_with(|| Window {
                reset_at: now + self.window,
                count: 0,
            });

        if now >= w.reset_at {
            w.reset_at = now + self.window;
            w.count = 0;
        }

        w.count += 1;
        w.count <= self.limit
    }
}

/// Fail-closed backend: used when a shared backend is configured but unusable,
/// so the gateway denies rather than falling back to a per-process budget.
pub struct FailClosedBackend;

#[async_trait]
impl RateLimitBackend for FailClosedBackend {
    async fn check(&self, _key: &str) -> bool {
        false
    }
}

/// Atomically increment the window counter and set the expiry on the first hit.
/// A single script so the increment and the TTL cannot interleave across
/// replicas (a plain INCR-then-EXPIRE can leave a key without a TTL).
const INCR_WINDOW_LUA: &str = r#"
local current = redis.call('INCR', KEYS[1])
if current == 1 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
end
return current
"#;

/// Redis/KeyDB fixed-window backend: one atomic counter per tenant per window,
/// shared across replicas. The connection is opened lazily on first use; a
/// connection or script error denies the request (fail closed).
pub struct RedisBackend {
    client: redis::Client,
    limit: u32,
    window: Duration,
    connection: OnceCell<ConnectionManager>,
}

impl RedisBackend {
    /// Build from an explicit URL. URL parsing does not connect, so this is
    /// cheap and side-effect free.
    pub fn from_url(url: &str, limit: u32, window: Duration) -> Option<Self> {
        match redis::Client::open(url) {
            Ok(client) => Some(Self {
                client,
                limit,
                window,
                connection: OnceCell::new(),
            }),
            Err(err) => {
                tracing::error!(error = %err, "invalid Redis URL for rate limiter; failing closed");
                None
            }
        }
    }

    /// Build from `REDIS_URL` (preferred) or `KEYDB_URL`. `None` when neither is
    /// set, so the caller can fail closed.
    pub fn from_env(limit: u32, window: Duration) -> Option<Self> {
        let url = std::env::var("REDIS_URL")
            .ok()
            .or_else(|| std::env::var("KEYDB_URL").ok())
            .filter(|u| !u.trim().is_empty())?;
        Self::from_url(&url, limit, window)
    }

    async fn connection(&self) -> Option<&ConnectionManager> {
        self.connection
            .get_or_try_init(|| async { self.client.get_connection_manager().await })
            .await
            .ok()
    }
}

#[async_trait]
impl RateLimitBackend for RedisBackend {
    async fn check(&self, key: &str) -> bool {
        let Some(connection) = self.connection().await else {
            return false;
        };
        let mut connection = connection.clone();
        let result: redis::RedisResult<u64> = redis::Script::new(INCR_WINDOW_LUA)
            .key(format!("conxian:ratelimit:{key}"))
            .arg(self.window.as_millis() as u64)
            .invoke_async(&mut connection)
            .await;
        match result {
            Ok(count) => count <= u64::from(self.limit),
            Err(err) => {
                tracing::warn!(error = %err, "rate limit backend error; failing closed");
                false
            }
        }
    }
}

/// Per-tenant rate limiter backed by a pluggable [`RateLimitBackend`].
#[derive(Clone)]
pub struct RateLimiter {
    backend: Arc<dyn RateLimitBackend>,
}

impl RateLimiter {
    /// Process-local limiter (single replica / tests).
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            backend: Arc::new(InProcessBackend::new(limit, window)),
        }
    }

    /// Build from the environment. `RATE_LIMIT_BACKEND`:
    /// - unset / `in_process` / `memory` -> process-local fixed window;
    /// - `shared` / `redis` / `keydb` -> Redis/KeyDB atomic counter when
    ///   `REDIS_URL`/`KEYDB_URL` is set, otherwise fail closed;
    /// - anything else -> fail closed.
    pub fn from_env(limit: u32) -> Self {
        let window = Duration::from_secs(60);
        let backend = std::env::var("RATE_LIMIT_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match backend.as_str() {
            "" | "in_process" | "inprocess" | "memory" => Self::new(limit, window),
            "shared" | "redis" | "keydb" => match RedisBackend::from_env(limit, window) {
                Some(redis) => Self::with_backend(Arc::new(redis)),
                None => {
                    tracing::warn!(
                        backend = %backend,
                        "RATE_LIMIT_BACKEND requests a shared backend but no REDIS_URL/KEYDB_URL \
                         is set; failing closed (managed requests denied)"
                    );
                    Self::with_backend(Arc::new(FailClosedBackend))
                }
            },
            other => {
                tracing::error!(backend = %other, "unknown RATE_LIMIT_BACKEND; failing closed");
                Self::with_backend(Arc::new(FailClosedBackend))
            }
        }
    }

    /// Wrap an explicit backend (tests and shared adapters).
    pub fn with_backend(backend: Arc<dyn RateLimitBackend>) -> Self {
        Self { backend }
    }

    /// Record one request for `key`. Returns `true` when within budget.
    pub async fn check(&self, key: &str) -> bool {
        self.backend.check(key).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn allows_up_to_limit_then_blocks() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60));
        assert!(limiter.check("tenant-a").await);
        assert!(limiter.check("tenant-a").await);
        assert!(limiter.check("tenant-a").await);
        assert!(!limiter.check("tenant-a").await);
    }

    #[tokio::test]
    async fn tenants_are_isolated() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        assert!(limiter.check("tenant-a").await);
        assert!(limiter.check("tenant-a").await);
        assert!(!limiter.check("tenant-a").await);
        // A different tenant still has its own budget.
        assert!(limiter.check("tenant-b").await);
        assert!(limiter.check("tenant-b").await);
    }

    #[tokio::test]
    async fn fail_closed_backend_denies_everything() {
        let limiter = RateLimiter::with_backend(Arc::new(FailClosedBackend));
        assert!(!limiter.check("tenant-a").await);
        assert!(!limiter.check("tenant-a").await);
    }

    #[test]
    fn redis_backend_parses_url_without_connecting() {
        assert!(
            RedisBackend::from_url("redis://127.0.0.1:6379", 10, Duration::from_secs(60)).is_some()
        );
        assert!(RedisBackend::from_url("not-a-url", 10, Duration::from_secs(60)).is_none());
    }
}

#[cfg(test)]
mod replica_tests {
    use super::*;

    #[tokio::test]
    async fn two_replicas_share_one_budget() {
        let backend: Arc<dyn RateLimitBackend> =
            Arc::new(InProcessBackend::new(5, Duration::from_secs(60)));
        let replica_a = RateLimiter::with_backend(Arc::clone(&backend));
        let replica_b = RateLimiter::with_backend(Arc::clone(&backend));
        let mut allowed = 0u32;
        for i in 0..20 {
            let limiter = if i % 2 == 0 {
                replica_a.clone()
            } else {
                replica_b.clone()
            };
            if limiter.check("tenant-a").await {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 5, "two replicas must share one budget");
    }

    #[tokio::test]
    async fn concurrent_replicas_do_not_exceed_budget() {
        let backend: Arc<dyn RateLimitBackend> =
            Arc::new(InProcessBackend::new(10, Duration::from_secs(60)));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let limiter = RateLimiter::with_backend(Arc::clone(&backend));
            handles.push(tokio::spawn(async move {
                let mut allowed = 0u32;
                for _ in 0..5 {
                    if limiter.check("tenant-a").await {
                        allowed += 1;
                    }
                }
                allowed
            }));
        }
        let mut total = 0u32;
        for handle in handles {
            total += handle.await.expect("join");
        }
        assert_eq!(total, 10, "concurrent replicas must not exceed one budget");
    }
}
