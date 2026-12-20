//! Lock-free counters for the request path.
//!
//! These live outside `GatewayState`'s `RwLock` on purpose. The request
//! middleware runs on every request, so taking the state write lock there
//! would turn the instrumentation into a serialisation point for the whole
//! gateway. Atomic counters keep the hot path lock-free and still give a
//! single place to read a consistent snapshot for `/metrics`.

use std::sync::atomic::{AtomicU64, Ordering};

/// Outcome recorded by a dedicated verification endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationOutcome {
    /// A verifier ran and accepted the claim.
    Success,
    /// A verifier ran and rejected the claim, or returned an error.
    Failure,
}

/// Process-local request and verification counters.
///
/// Fields are public so test harnesses can set deterministic values; production
/// code only ever adds to them through the `record_*` methods.
#[derive(Debug, Default)]
pub struct RequestCounters {
    pub total: AtomicU64,
    pub health: AtomicU64,
    pub metrics: AtomicU64,
    pub state: AtomicU64,
    pub verification_requests: AtomicU64,
    pub verification_success: AtomicU64,
    pub verification_failure: AtomicU64,
}

/// A consistent-enough read of [`RequestCounters`] for rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestCounterSnapshot {
    pub total: u64,
    pub health: u64,
    pub metrics: u64,
    pub state: u64,
    pub verification_requests: u64,
    pub verification_success: u64,
    pub verification_failure: u64,
}

impl RequestCounters {
    /// Count one request. `path` should be the matched route template so that
    /// parameterised routes do not inflate the classification.
    pub fn record_request(&self, path: &str) {
        self.total.fetch_add(1, Ordering::Relaxed);
        if path.contains("/health") {
            self.health.fetch_add(1, Ordering::Relaxed);
        } else if path.contains("/metrics") {
            self.metrics.fetch_add(1, Ordering::Relaxed);
        } else if path.contains("/state") {
            self.state.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Count one verification attempt and its outcome.
    pub fn record_verification(&self, outcome: VerificationOutcome) {
        self.verification_requests.fetch_add(1, Ordering::Relaxed);
        match outcome {
            VerificationOutcome::Success => {
                self.verification_success.fetch_add(1, Ordering::Relaxed);
            }
            VerificationOutcome::Failure => {
                self.verification_failure.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn snapshot(&self) -> RequestCounterSnapshot {
        RequestCounterSnapshot {
            total: self.total.load(Ordering::Relaxed),
            health: self.health.load(Ordering::Relaxed),
            metrics: self.metrics.load(Ordering::Relaxed),
            state: self.state.load(Ordering::Relaxed),
            verification_requests: self.verification_requests.load(Ordering::Relaxed),
            verification_success: self.verification_success.load(Ordering::Relaxed),
            verification_failure: self.verification_failure.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_total_and_classifies_health() {
        let counters = RequestCounters::default();
        counters.record_request("/health/live");
        counters.record_request("/api/v1/chains/rpc");

        let snap = counters.snapshot();
        assert_eq!(snap.total, 2);
        assert_eq!(snap.health, 1);
        assert_eq!(snap.metrics, 0);
        assert_eq!(snap.state, 0);
    }

    #[test]
    fn verification_attempts_always_increment_and_split_by_outcome() {
        let counters = RequestCounters::default();
        counters.record_verification(VerificationOutcome::Success);
        counters.record_verification(VerificationOutcome::Failure);
        counters.record_verification(VerificationOutcome::Failure);

        let snap = counters.snapshot();
        assert_eq!(snap.verification_requests, 3);
        assert_eq!(snap.verification_success, 1);
        assert_eq!(snap.verification_failure, 2);
        assert_eq!(
            snap.verification_requests,
            snap.verification_success + snap.verification_failure
        );
    }
}
