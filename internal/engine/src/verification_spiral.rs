//! Verification conservation diagnostics.
//!
//! A verification pipeline admits work, resolves some of it, and carries the
//! rest. That is an accounting identity, not a forecast:
//!
//! ```text
//! arrivals = completed + failed + in_flight
//! residual = arrivals - completed - failed
//! ```
//!
//! A positive residual is admitted work that has not resolved yet. A negative
//! residual means the counters disagree with themselves — a double count, a
//! reset, or two processes writing the same total — and is reported as
//! `Inconsistent` rather than clamped to zero, because a silent clamp would
//! hide exactly the fault this exists to expose.
//!
//! Diagnostic only. Nothing here may gate routing, settlement or admission
//! until the model has been calibrated against production telemetry; see
//! `docs/research/DUAL_SPIRAL_CONSERVATION.md`, which also records the upstream
//! attribution this module does not restate.

use serde::{Deserialize, Serialize};

/// Schema version of the emitted snapshot.
pub const VERIFICATION_SPIRAL_SCHEMA_VERSION: u32 = 1;

/// Cumulative counters a verification pipeline can supply from its own state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCounters {
    /// Requests admitted for verification.
    pub arrivals: u64,
    /// Requests that verified successfully.
    pub completed: u64,
    /// Requests that were rejected by verification.
    pub failed: u64,
}

/// What the accounting identity says about the pipeline right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpiralEquilibrium {
    /// Nothing has been admitted yet.
    NoTraffic,
    /// Every admitted request has resolved.
    Balanced,
    /// Admitted work is still outstanding.
    Backlog,
    /// Counters contradict the identity; treat the numbers as unreliable.
    Inconsistent,
}

/// A point-in-time view of the verification pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VerificationSpiral {
    pub schema_version: u32,
    pub arrivals: u64,
    pub completed: u64,
    pub failed: u64,
    /// Admitted minus resolved. Negative values are reported, not clamped.
    pub residual: i64,
    /// Share of resolved requests that verified, when anything has resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clearance_ratio: Option<f64>,
    pub equilibrium: SpiralEquilibrium,
}

impl VerificationSpiral {
    /// Derive the snapshot from cumulative counters.
    pub fn observe(counters: VerificationCounters) -> Self {
        let resolved = counters.completed as i128 + counters.failed as i128;
        let residual = counters.arrivals as i128 - resolved;

        let equilibrium = if counters.arrivals == 0 {
            SpiralEquilibrium::NoTraffic
        } else if residual > 0 {
            SpiralEquilibrium::Backlog
        } else if residual == 0 {
            SpiralEquilibrium::Balanced
        } else {
            SpiralEquilibrium::Inconsistent
        };

        let clearance_ratio = (resolved > 0).then(|| counters.completed as f64 / resolved as f64);

        Self {
            schema_version: VERIFICATION_SPIRAL_SCHEMA_VERSION,
            arrivals: counters.arrivals,
            completed: counters.completed,
            failed: counters.failed,
            residual: residual.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            clearance_ratio,
            equilibrium,
        }
    }

    /// Whether the counters hold the identity. False means do not trust them.
    pub fn is_consistent(&self) -> bool {
        self.equilibrium != SpiralEquilibrium::Inconsistent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_traffic_reports_no_traffic() {
        let spiral = VerificationSpiral::observe(VerificationCounters::default());
        assert_eq!(spiral.equilibrium, SpiralEquilibrium::NoTraffic);
        assert_eq!(spiral.residual, 0);
        assert_eq!(spiral.clearance_ratio, None);
    }

    #[test]
    fn every_admitted_request_resolved_is_balanced() {
        let spiral = VerificationSpiral::observe(VerificationCounters {
            arrivals: 120,
            completed: 100,
            failed: 20,
        });
        assert_eq!(spiral.equilibrium, SpiralEquilibrium::Balanced);
        assert_eq!(spiral.residual, 0);
        assert_eq!(spiral.clearance_ratio, Some(0.8333333333333334));
    }

    #[test]
    fn outstanding_work_is_reported_as_backlog() {
        let spiral = VerificationSpiral::observe(VerificationCounters {
            arrivals: 150,
            completed: 100,
            failed: 20,
        });
        assert_eq!(spiral.equilibrium, SpiralEquilibrium::Backlog);
        assert_eq!(spiral.residual, 30);
    }

    #[test]
    fn more_resolved_than_admitted_is_inconsistent() {
        let spiral = VerificationSpiral::observe(VerificationCounters {
            arrivals: 100,
            completed: 100,
            failed: 5,
        });
        assert_eq!(spiral.equilibrium, SpiralEquilibrium::Inconsistent);
        assert_eq!(spiral.residual, -5);
        assert!(!spiral.is_consistent());
    }

    #[test]
    fn counters_near_the_limit_do_not_overflow() {
        let spiral = VerificationSpiral::observe(VerificationCounters {
            arrivals: u64::MAX,
            completed: u64::MAX,
            failed: u64::MAX,
        });
        assert_eq!(spiral.equilibrium, SpiralEquilibrium::Inconsistent);
        // The exact residual overflows i64; it saturates rather than wrapping.
        assert_eq!(spiral.residual, i64::MIN);
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let spiral = VerificationSpiral::observe(VerificationCounters {
            arrivals: 9,
            completed: 7,
            failed: 1,
        });
        let encoded = serde_json::to_string(&spiral).expect("serialize");
        let decoded: VerificationSpiral = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, spiral);
    }
}
