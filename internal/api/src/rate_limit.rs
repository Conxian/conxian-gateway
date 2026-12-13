//! Per-tenant fixed-window rate limiting for the Managed SaaS Gateway surface.
//!
//! A [`RateLimiter`] wraps a pluggable [`RateLimitBackend`]. The default backend
//! is process-local (a short `Mutex` critical section). A shared backend can be
//! requested with `RATE_LIMIT_BACKEND`; when one is requested but not wired, the
//! limiter fails closed (denies every request) rather than silently falling back
//! to a per-process budget that a multi-replica deployment would multiply.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One rate-limit decision backend. `check` records one request for `key` and
/// returns `true` when it is within budget, `false` when the key is over budget
/// or the backend cannot answer (fail closed).
pub trait RateLimitBackend: Send + Sync {
    fn check(&self, key: &str) -> bool;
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

impl RateLimitBackend for InProcessBackend {
    fn check(&self, key: &str) -> bool {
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

/// Fail-closed backend: used when a shared backend is configured but not wired,
/// so the gateway denies rather than falling back to a per-process budget.
pub struct FailClosedBackend;

impl RateLimitBackend for FailClosedBackend {
    fn check(&self, _key: &str) -> bool {
        false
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
    /// - `shared` / `redis` / `keydb` -> fail closed until a shared counter
    ///   backend is wired (never silently downgrade to per-process);
    /// - anything else -> fail closed.
    pub fn from_env(limit: u32) -> Self {
        let window = Duration::from_secs(60);
        let backend = std::env::var("RATE_LIMIT_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match backend.as_str() {
            "" | "in_process" | "inprocess" | "memory" => Self::new(limit, window),
            "shared" | "redis" | "keydb" => {
                tracing::warn!(
                    backend = %backend,
                    "RATE_LIMIT_BACKEND requests a shared backend that is not wired; \
                     failing closed (managed requests denied) until it is"
                );
                Self::with_backend(Arc::new(FailClosedBackend))
            }
            other => {
                tracing::error!(backend = %other, "unknown RATE_LIMIT_BACKEND; failing closed");
                Self::with_backend(Arc::new(FailClosedBackend))
            }
        }
    }

    /// Wrap an explicit backend (tests and future shared adapters).
    pub fn with_backend(backend: Arc<dyn RateLimitBackend>) -> Self {
        Self { backend }
    }

    /// Record one request for `key`. Returns `true` when within budget.
    pub fn check(&self, key: &str) -> bool {
        self.backend.check(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_limit_then_blocks() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60));
        assert!(limiter.check("tenant-a"));
        assert!(limiter.check("tenant-a"));
        assert!(limiter.check("tenant-a"));
        assert!(!limiter.check("tenant-a"));
    }

    #[test]
    fn tenants_are_isolated() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        assert!(limiter.check("tenant-a"));
        assert!(limiter.check("tenant-a"));
        assert!(!limiter.check("tenant-a"));
        // A different tenant still has its own budget.
        assert!(limiter.check("tenant-b"));
        assert!(limiter.check("tenant-b"));
    }

    #[test]
    fn fail_closed_backend_denies_everything() {
        let limiter = RateLimiter::with_backend(Arc::new(FailClosedBackend));
        assert!(!limiter.check("tenant-a"));
        assert!(!limiter.check("tenant-a"));
    }
}
