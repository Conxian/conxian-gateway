//! Versioned bindings for measured rail-cost and congestion inputs (#531).
//!
//! A measured input records where a number came from, its unit, and when it was
//! observed. Missing, stale, or failed sources are explicit states — never a
//! zero, a default, or a carried-forward estimate. Configured policy floors are
//! a separate type so they can never be read as measured data.

use serde::{Deserialize, Serialize};

/// Schema version for the input bindings. Bump on any breaking change.
pub const INPUT_BINDING_VERSION: u32 = 1;

/// The rail and network a measurement applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RailBinding {
    pub rail: String,
    pub network: String,
}

impl RailBinding {
    pub fn new(rail: impl Into<String>, network: impl Into<String>) -> Self {
        Self {
            rail: rail.into(),
            network: network.into(),
        }
    }
}

/// The unit of a measured value. Explicit so a sats/vByte figure can never be
/// read as a USD figure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    SatsPerVbyte,
    SatsPerTransaction,
    UsdCentsPerTransaction,
    BasisPoints,
}

/// Where a measurement came from and, when available, the exact revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    pub name: String,
    pub revision: Option<String>,
}

impl SourceRef {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            revision: None,
        }
    }

    pub fn with_revision(mut self, revision: impl Into<String>) -> Self {
        self.revision = Some(revision.into());
        self
    }
}

/// A single observation with its unit, source, and observation time (unix s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation<T> {
    pub value: T,
    pub unit: Unit,
    pub source: SourceRef,
    pub observed_at: u64,
}

impl<T> Observation<T> {
    pub fn new(value: T, unit: Unit, source: SourceRef, observed_at: u64) -> Self {
        Self {
            value,
            unit,
            source,
            observed_at,
        }
    }
}

/// Why an input cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unusable {
    /// No observation has been recorded for this input.
    Missing,
    /// The source failed on its last attempt.
    SourceFailed,
}

/// Freshness of an observation relative to a reference time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
}

/// A measured input: either an observation or an explicit unusable state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MeasuredInput<T> {
    Observed(Observation<T>),
    Unusable { reason: Unusable },
}

impl<T> MeasuredInput<T> {
    pub fn missing() -> Self {
        Self::Unusable {
            reason: Unusable::Missing,
        }
    }

    pub fn source_failed() -> Self {
        Self::Unusable {
            reason: Unusable::SourceFailed,
        }
    }

    pub fn observed(observation: Observation<T>) -> Self {
        Self::Observed(observation)
    }
}

/// The result of resolving an input at a reference time with a freshness bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution<'a, T> {
    /// Fresh and usable.
    Usable(&'a Observation<T>),
    /// Present but older than the freshness bound; not a usable number.
    Stale(&'a Observation<T>),
    /// Explicitly unusable.
    Unusable(Unusable),
}

/// Classify an observation as fresh or stale at `now` (unix s) given a maximum
/// age in seconds. Clock skew (`observed_at > now`) is treated as fresh rather
/// than a negative age.
pub fn freshness(observed_at: u64, now: u64, max_age_secs: u64) -> Freshness {
    if now.saturating_sub(observed_at) <= max_age_secs {
        Freshness::Fresh
    } else {
        Freshness::Stale
    }
}

/// Resolve a measured input at `now`, rejecting stale data. Callers must use a
/// `Usable` value only; `Stale` and `Unusable` are not numbers.
pub fn resolve<T>(input: &MeasuredInput<T>, now: u64, max_age_secs: u64) -> Resolution<'_, T> {
    match input {
        MeasuredInput::Observed(obs) => match freshness(obs.observed_at, now, max_age_secs) {
            Freshness::Fresh => Resolution::Usable(obs),
            Freshness::Stale => Resolution::Stale(obs),
        },
        MeasuredInput::Unusable { reason } => Resolution::Unusable(*reason),
    }
}

/// A configured policy floor. This is policy, not measurement, and is a
/// distinct type so it cannot be passed where an observation is expected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredFloor {
    pub binding: RailBinding,
    pub value: u64,
    pub unit: Unit,
    /// Reference to the policy decision that set this floor.
    pub policy_ref: String,
}

/// A resolved scalar input value at a reference time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedValue {
    Usable(u64),
    Stale(u64),
    Unusable(Unusable),
}

/// Resolve a `u64` input to an owned, copyable status.
pub fn resolve_value(input: &MeasuredInput<u64>, now: u64, max_age_secs: u64) -> ResolvedValue {
    match resolve(input, now, max_age_secs) {
        Resolution::Usable(o) => ResolvedValue::Usable(o.value),
        Resolution::Stale(o) => ResolvedValue::Stale(o.value),
        Resolution::Unusable(reason) => ResolvedValue::Unusable(reason),
    }
}

/// The measured inputs a rail needs to price a transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RailInputs {
    pub binding: RailBinding,
    pub cost: MeasuredInput<u64>,
    pub congestion: MeasuredInput<u64>,
    pub max_age_secs: u64,
}

/// The resolved status of a rail's inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailInputStatus {
    pub cost: ResolvedValue,
    pub congestion: ResolvedValue,
}

impl RailInputStatus {
    /// Both inputs must be fresh; a stale or missing input is not a number.
    pub fn is_priceable(&self) -> bool {
        matches!(self.cost, ResolvedValue::Usable(_))
            && matches!(self.congestion, ResolvedValue::Usable(_))
    }
}

impl RailInputs {
    pub fn evaluate(&self, now: u64) -> RailInputStatus {
        RailInputStatus {
            cost: resolve_value(&self.cost, now, self.max_age_secs),
            congestion: resolve_value(&self.congestion, now, self.max_age_secs),
        }
    }
}

/// Which rail input an observation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Cost,
    Congestion,
}

/// A runtime observation recorded separately from the pricing decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedObservation {
    pub binding: RailBinding,
    pub kind: InputKind,
    pub observation: Observation<u64>,
}

/// Append-only in-memory log of runtime observations.
#[derive(Debug, Default, Clone)]
pub struct ObservationLog {
    entries: Vec<RecordedObservation>,
}

impl ObservationLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, entry: RecordedObservation) {
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[RecordedObservation] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The JSON body of a remote measured-input feed.
#[derive(Debug, Deserialize)]
struct FeedPayload {
    value: u64,
    unit: Unit,
    observed_at: u64,
    source: String,
    #[serde(default)]
    revision: Option<String>,
}

/// Parse a feed body into a measured input. A malformed body is an explicit
/// source failure upstream, never a guessed value.
pub fn parse_feed_payload(body: &str) -> Result<MeasuredInput<u64>, serde_json::Error> {
    let payload: FeedPayload = serde_json::from_str(body)?;
    Ok(MeasuredInput::observed(Observation::new(
        payload.value,
        payload.unit,
        SourceRef {
            name: payload.source,
            revision: payload.revision,
        },
        payload.observed_at,
    )))
}

/// Fetch one observation from an HTTP feed. Any transport, status, or parse
/// error yields `Unusable{SourceFailed}` (fail closed). Network I/O lives here,
/// in the engine, never in lib-conxian-core.
pub fn fetch_measured_input(url: &str, timeout_secs: u64) -> MeasuredInput<u64> {
    match minreq::get(url).with_timeout(timeout_secs).send() {
        Ok(response) if (200..300).contains(&response.status_code) => match response.as_str() {
            Ok(body) => parse_feed_payload(body).unwrap_or_else(|_| MeasuredInput::source_failed()),
            Err(_) => MeasuredInput::source_failed(),
        },
        _ => MeasuredInput::source_failed(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(value: u64, unit: Unit, observed_at: u64) -> Observation<u64> {
        Observation::new(
            value,
            unit,
            SourceRef::new("mempool.space").with_revision("2026-12-13"),
            observed_at,
        )
    }

    #[test]
    fn freshness_boundary_is_inclusive() {
        assert_eq!(freshness(1_000, 1_000, 60), Freshness::Fresh);
        assert_eq!(freshness(1_000, 1_060, 60), Freshness::Fresh);
        assert_eq!(freshness(1_000, 1_061, 60), Freshness::Stale);
    }

    #[test]
    fn clock_skew_is_treated_as_fresh() {
        // observed_at is ahead of now; age must not wrap to a huge value.
        assert_eq!(freshness(2_000, 1_000, 60), Freshness::Fresh);
    }

    #[test]
    fn fresh_observation_resolves_usable() {
        let input = MeasuredInput::observed(obs(12, Unit::SatsPerVbyte, 1_000));
        match resolve(&input, 1_030, 60) {
            Resolution::Usable(o) => assert_eq!(o.value, 12),
            other => panic!("expected usable, got {other:?}"),
        }
    }

    #[test]
    fn stale_observation_is_not_usable() {
        let input = MeasuredInput::observed(obs(12, Unit::SatsPerVbyte, 1_000));
        assert!(matches!(resolve(&input, 1_500, 60), Resolution::Stale(_)));
    }

    #[test]
    fn missing_and_source_failed_are_explicit() {
        let missing: MeasuredInput<u64> = MeasuredInput::missing();
        assert_eq!(
            resolve(&missing, 1_000, 60),
            Resolution::Unusable(Unusable::Missing)
        );

        let failed: MeasuredInput<u64> = MeasuredInput::source_failed();
        assert_eq!(
            resolve(&failed, 1_000, 60),
            Resolution::Unusable(Unusable::SourceFailed)
        );
    }

    #[test]
    fn units_are_distinct() {
        assert_ne!(Unit::SatsPerVbyte, Unit::UsdCentsPerTransaction);
        assert_ne!(Unit::SatsPerTransaction, Unit::BasisPoints);
    }

    #[test]
    fn unusable_serializes_with_state_tag() {
        let input: MeasuredInput<u64> = MeasuredInput::missing();
        let json = serde_json::to_string(&input).unwrap();
        assert!(json.contains("\"state\":\"unusable\""));
        assert!(json.contains("\"reason\":\"missing\""));
    }

    #[test]
    fn observation_round_trips_with_provenance() {
        let input = MeasuredInput::observed(obs(12, Unit::SatsPerVbyte, 1_000));
        let json = serde_json::to_string(&input).unwrap();
        assert!(json.contains("\"state\":\"observed\""));
        assert!(json.contains("\"unit\":\"sats_per_vbyte\""));
        assert!(json.contains("\"revision\":\"2026-12-13\""));
        let back: MeasuredInput<u64> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, input);
    }

    #[test]
    fn configured_floor_is_policy_not_measurement() {
        let floor = ConfiguredFloor {
            binding: RailBinding::new("lightning", "mainnet"),
            value: 1_000,
            unit: Unit::SatsPerTransaction,
            policy_ref: "business#1343".into(),
        };
        let json = serde_json::to_string(&floor).unwrap();
        assert!(json.contains("\"policy_ref\":\"business#1343\""));
        // The floor carries no observation time: it can never masquerade as
        // measured data.
        assert!(!json.contains("observed_at"));
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    fn observation(value: u64, at: u64) -> Observation<u64> {
        Observation::new(
            value,
            Unit::SatsPerVbyte,
            SourceRef::new("mempool.space"),
            at,
        )
    }

    fn rail(cost: MeasuredInput<u64>, congestion: MeasuredInput<u64>) -> RailInputs {
        RailInputs {
            binding: RailBinding::new("bitcoin", "mainnet"),
            cost,
            congestion,
            max_age_secs: 60,
        }
    }

    #[test]
    fn priceable_only_when_both_inputs_are_fresh() {
        let inputs = rail(
            MeasuredInput::observed(observation(12, 1_000)),
            MeasuredInput::observed(observation(500, 1_000)),
        );
        assert!(inputs.evaluate(1_030).is_priceable());
    }

    #[test]
    fn stale_inputs_block_pricing() {
        let inputs = rail(
            MeasuredInput::observed(observation(12, 1_000)),
            MeasuredInput::observed(observation(500, 1_000)),
        );
        let status = inputs.evaluate(1_500);
        assert_eq!(status.cost, ResolvedValue::Stale(12));
        assert_eq!(status.congestion, ResolvedValue::Stale(500));
        assert!(!status.is_priceable());
    }

    #[test]
    fn missing_input_blocks_pricing() {
        let inputs = rail(
            MeasuredInput::observed(observation(12, 1_000)),
            MeasuredInput::missing(),
        );
        let status = inputs.evaluate(1_000);
        assert_eq!(
            status.congestion,
            ResolvedValue::Unusable(Unusable::Missing)
        );
        assert!(!status.is_priceable());
    }

    #[test]
    fn observation_log_keeps_runtime_records_separate() {
        let mut log = ObservationLog::new();
        assert!(log.is_empty());
        log.record(RecordedObservation {
            binding: RailBinding::new("bitcoin", "mainnet"),
            kind: InputKind::Cost,
            observation: observation(12, 1_000),
        });
        assert_eq!(log.len(), 1);
        assert_eq!(log.entries()[0].kind, InputKind::Cost);
    }
}

#[cfg(test)]
mod feed_tests {
    use super::*;

    #[test]
    fn feed_payload_parses_observation() {
        let body = r#"{"value":12,"unit":"sats_per_vbyte","observed_at":1000,"source":"mempool","revision":"abc"}"#;
        match parse_feed_payload(body).expect("parse") {
            MeasuredInput::Observed(o) => {
                assert_eq!(o.value, 12);
                assert_eq!(o.unit, Unit::SatsPerVbyte);
                assert_eq!(o.source.name, "mempool");
                assert_eq!(o.source.revision.as_deref(), Some("abc"));
                assert_eq!(o.observed_at, 1_000);
            }
            other => panic!("expected observed, got {other:?}"),
        }
    }

    #[test]
    fn feed_payload_rejects_malformed_or_unknown_unit() {
        assert!(parse_feed_payload("not json").is_err());
        assert!(
            parse_feed_payload(r#"{"value":12,"unit":"bogus","observed_at":1,"source":"x"}"#)
                .is_err()
        );
        assert!(parse_feed_payload(r#"{"value":12,"unit":"basis_points"}"#).is_err());
    }

    #[test]
    fn fetch_failure_fails_closed() {
        // Connection refused: a transport error must map to SourceFailed, never a value.
        let input = fetch_measured_input("http://127.0.0.1:1/", 1);
        assert_eq!(input, MeasuredInput::source_failed());
    }
}
