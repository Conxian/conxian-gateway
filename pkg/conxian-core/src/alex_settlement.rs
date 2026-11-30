//! ALEX venue profile over the venue-neutral settlement contract.
//!
//! [`crate::venue`] owns the types, validation and policy logic. This module
//! supplies only the ALEX-specific values and the convenience wrappers the
//! gateway has always called, so behaviour and call sites are unchanged.
//!
//! Adding a second venue means adding a profile like this one, not editing
//! `venue.rs`.

use crate::venue::{VenueProfile, VENUE_EXPOSURE_SAFETY_CEILING_BPS};

pub use crate::venue::{
    VerifiedVenueManifest as VerifiedAlexVenueManifest,
    VenueAdminState as AlexAdminState,
    VenueAllowlistEntry as AlexVenueAllowlistEntry,
    VenueAssetRef as AlexAssetRef,
    VenueExposureSnapshot as AlexExposureSnapshot,
    VenueHelperRef as AlexHelperRef,
    VenueIntentStatus as AlexIntentStatus,
    VenueManifest as AlexVenueManifest,
    VenueManifestRejection as AlexManifestRejection,
    VenueNetwork as AlexNetwork,
    VenuePolicy as AlexSettlementPolicy,
    VenuePolicyDecision as AlexPolicyDecision,
    VenuePolicyRejection as AlexPolicyRejection,
    VenuePoolRef as AlexPoolRef,
    VenuePrincipal as AlexPrincipal,
    VenueQuoteSnapshot as AlexQuoteSnapshot,
    VenueSettlementRequest as AlexSettlementRequest,
    VenueSnapshot as AlexVenueSnapshot,
    VenueSourceClass as AlexSourceClass,
    VenueSourceSnapshot as AlexSourceSnapshot,
    VenueUnsignedSettlementIntent as AlexUnsignedSettlementIntent,
};

/// The only manifest version the ALEX profile accepts.
pub const ALEX_VENUE_MANIFEST_VERSION: &str = "alex-venue-manifest-v1";

/// The issue's proposed 20% exposure limit is represented only as an upper
/// safety bound. A concrete policy must still provide `max_exposure_bps`.
pub const ALEX_EXPOSURE_SAFETY_CEILING_BPS: u32 = VENUE_EXPOSURE_SAFETY_CEILING_BPS;

/// Everything that distinguishes ALEX from another settlement venue.
pub const ALEX_VENUE_PROFILE: VenueProfile = VenueProfile {
    id: "alex",
    manifest_version: ALEX_VENUE_MANIFEST_VERSION,
    intent_version: "alex-unsigned-intent-v1",
    intent_hash_domain: b"conxian:alex:unsigned-intent:v1\0",
    intent_dedupe_prefix: "alex-intent-v1",
    mainnet_principal_prefix: "SP",
    testnet_principal_prefix: "ST",
};

impl AlexPrincipal {
    pub fn new(
        network: AlexNetwork,
        value: impl Into<String>,
    ) -> Result<Self, AlexPolicyRejection> {
        Self::new_in(network, value, &ALEX_VENUE_PROFILE)
    }

    pub fn validate(&self) -> Result<(), AlexPolicyRejection> {
        self.validate_in(&ALEX_VENUE_PROFILE)
    }
}

impl AlexSettlementPolicy {
    pub fn evaluate(
        &self,
        request: &AlexSettlementRequest,
        now_epoch_secs: u64,
    ) -> Result<AlexUnsignedSettlementIntent, AlexPolicyRejection> {
        self.evaluate_in(request, now_epoch_secs, &ALEX_VENUE_PROFILE)
    }
}

impl AlexVenueManifest {
    pub fn verify_at(
        &self,
        now_epoch_secs: u64,
    ) -> Result<VerifiedAlexVenueManifest, AlexManifestRejection> {
        self.verify_at_in(now_epoch_secs, &ALEX_VENUE_PROFILE)
    }
}

impl VerifiedAlexVenueManifest {
    pub fn verify_at(&self, now_epoch_secs: u64) -> Result<(), AlexManifestRejection> {
        self.verify_at_in(now_epoch_secs, &ALEX_VENUE_PROFILE)
    }
}

impl AlexUnsignedSettlementIntent {
    pub fn compute_intent_hash(&self) -> String {
        self.compute_intent_hash_in(&ALEX_VENUE_PROFILE)
    }

    pub fn dedupe_key(&self) -> String {
        self.dedupe_key_in(&ALEX_VENUE_PROFILE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAINNET_ASSET_IN: &str = "SP000000000000000000002Q6VF78.usdcx";
    const MAINNET_ASSET_OUT: &str = "SP000000000000000000002Q6VF78.sbtc";
    const MAINNET_POOL: &str = "SP000000000000000000002Q6VF78.alex-pool";
    const MAINNET_HELPER: &str = "SP000000000000000000002Q6VF78.alex-helper";
    const TESTNET_ASSET_IN: &str = "ST000000000000000000002Q6VF78.usdcx";
    const TESTNET_ASSET_OUT: &str = "ST000000000000000000002Q6VF78.sbtc";
    const TESTNET_POOL: &str = "ST000000000000000000002Q6VF78.alex-pool";
    const TESTNET_HELPER: &str = "ST000000000000000000002Q6VF78.alex-helper";

    fn principal(network: AlexNetwork, value: &str) -> AlexPrincipal {
        AlexPrincipal::new(network, value).unwrap()
    }

    fn venue(network: AlexNetwork) -> AlexVenueAllowlistEntry {
        let (asset_in, asset_out, pool, helper) = match network {
            AlexNetwork::Mainnet => (
                MAINNET_ASSET_IN,
                MAINNET_ASSET_OUT,
                MAINNET_POOL,
                MAINNET_HELPER,
            ),
            AlexNetwork::Testnet => (
                TESTNET_ASSET_IN,
                TESTNET_ASSET_OUT,
                TESTNET_POOL,
                TESTNET_HELPER,
            ),
        };
        AlexVenueAllowlistEntry {
            asset_in: AlexAssetRef::new(principal(network, asset_in)),
            asset_out: AlexAssetRef::new(principal(network, asset_out)),
            pool: AlexPoolRef::new(principal(network, pool)),
            helper: AlexHelperRef::new(principal(network, helper)),
        }
    }

    fn snapshot(network: AlexNetwork, source: AlexSourceClass) -> AlexVenueSnapshot {
        let allowed = venue(network);
        AlexVenueSnapshot {
            network,
            asset_in: allowed.asset_in,
            asset_out: allowed.asset_out,
            pool: allowed.pool,
            helper: allowed.helper,
            config_revision: "config-r1".to_string(),
            helper_code_hash: "code-hash-r1".to_string(),
            admin_state: AlexAdminState::KnownActive,
            source: AlexSourceSnapshot {
                classification: source,
                observed_at_epoch_secs: 1_000,
            },
        }
    }

    fn policy(network: AlexNetwork) -> AlexSettlementPolicy {
        AlexSettlementPolicy {
            policy_id: "alex-policy".to_string(),
            policy_revision: "policy-r1".to_string(),
            supported_network: network,
            allowed_venues: vec![venue(network)],
            expected_config_revision: "config-r1".to_string(),
            expected_helper_code_hash: "code-hash-r1".to_string(),
            max_quote_age_secs: 60,
            max_exposure_age_secs: 60,
            max_config_age_secs: 60,
            max_price_impact_bps: 500,
            max_exposure_bps: 2_000,
            exposure_safety_ceiling_bps: ALEX_EXPOSURE_SAFETY_CEILING_BPS,
        }
    }

    fn manifest(network: AlexNetwork) -> AlexVenueManifest {
        AlexVenueManifest {
            manifest_version: ALEX_VENUE_MANIFEST_VERSION.to_string(),
            manifest_id: "alex-test-venue".to_string(),
            manifest_revision: "policy-r1".to_string(),
            valid_from_epoch_secs: 900,
            expires_at_epoch_secs: 2_000,
            venue: snapshot(network, AlexSourceClass::Observed),
            policy: policy(network),
        }
    }

    fn request(network: AlexNetwork) -> AlexSettlementRequest {
        let allowed = venue(network);
        AlexSettlementRequest {
            network,
            asset_in: allowed.asset_in.clone(),
            asset_out: allowed.asset_out.clone(),
            pool: allowed.pool.clone(),
            helper: allowed.helper.clone(),
            amount_in: 100,
            min_dy: Some(90),
            quote: AlexQuoteSnapshot {
                amount_in: 100,
                amount_out: 100,
                quoted_at_epoch_secs: 1_000,
                expires_at_epoch_secs: 1_030,
                price_impact_bps: 100,
                source: AlexSourceSnapshot {
                    classification: AlexSourceClass::Observed,
                    observed_at_epoch_secs: 1_000,
                },
            },
            venue: snapshot(network, AlexSourceClass::Observed),
            policy_revision: "policy-r1".to_string(),
            requested_at_epoch_secs: 1_005,
            exposure: AlexExposureSnapshot {
                before: 0,
                after: 10,
                cap: 100,
                source: AlexSourceSnapshot {
                    classification: AlexSourceClass::Observed,
                    observed_at_epoch_secs: 1_000,
                },
            },
        }
    }

    fn evaluate(
        request: &AlexSettlementRequest,
    ) -> Result<AlexUnsignedSettlementIntent, AlexPolicyRejection> {
        policy(request.network).evaluate(request, 1_010)
    }

    #[test]
    fn allows_observed_request_as_unsigned_preparation() {
        let intent = evaluate(&request(AlexNetwork::Mainnet)).unwrap();
        assert_eq!(intent.decision, AlexPolicyDecision::AllowUnsigned);
        assert_eq!(intent.status, AlexIntentStatus::UnsignedPrepared);
        assert!(!intent.status.is_settled_or_completed());
        assert_eq!(intent.intent_hash.len(), 64);
        assert!(intent.dedupe_key().starts_with("alex-intent-v1:"));
    }

    #[test]
    fn rejects_wrong_network() {
        let value = request(AlexNetwork::Testnet);
        assert_eq!(
            policy(AlexNetwork::Mainnet).evaluate(&value, 1_010),
            Err(AlexPolicyRejection::UnsupportedNetwork)
        );
    }

    #[test]
    fn rejects_ticker_only_or_malformed_principals() {
        assert_eq!(
            AlexPrincipal::new(AlexNetwork::Mainnet, "sBTC"),
            Err(AlexPolicyRejection::MalformedPrincipal)
        );
        assert_eq!(
            AlexPrincipal::new(AlexNetwork::Mainnet, "SP123.bad principal"),
            Err(AlexPolicyRejection::MalformedPrincipal)
        );
    }

    #[test]
    fn rejects_wrong_asset_pool_and_helper() {
        let mut wrong_asset = request(AlexNetwork::Mainnet);
        wrong_asset.asset_in = AlexAssetRef::new(principal(
            AlexNetwork::Mainnet,
            "SP000000000000000000002Q6VF78.other-asset",
        ));
        wrong_asset.venue.asset_in = wrong_asset.asset_in.clone();
        assert_eq!(
            evaluate(&wrong_asset),
            Err(AlexPolicyRejection::AssetNotAllowlisted)
        );

        let mut wrong_pool = request(AlexNetwork::Mainnet);
        wrong_pool.pool = AlexPoolRef::new(principal(
            AlexNetwork::Mainnet,
            "SP000000000000000000002Q6VF78.other-pool",
        ));
        wrong_pool.venue.pool = wrong_pool.pool.clone();
        assert_eq!(
            evaluate(&wrong_pool),
            Err(AlexPolicyRejection::PoolNotAllowlisted)
        );

        let mut wrong_helper = request(AlexNetwork::Mainnet);
        wrong_helper.helper = AlexHelperRef::new(principal(
            AlexNetwork::Mainnet,
            "SP000000000000000000002Q6VF78.other-helper",
        ));
        wrong_helper.venue.helper = wrong_helper.helper.clone();
        assert_eq!(
            evaluate(&wrong_helper),
            Err(AlexPolicyRejection::HelperNotAllowlisted)
        );
    }

    #[test]
    fn rejects_missing_or_zero_minimum_output() {
        let mut missing = request(AlexNetwork::Mainnet);
        missing.min_dy = None;
        assert_eq!(
            evaluate(&missing),
            Err(AlexPolicyRejection::MissingMinimumOutput)
        );

        let mut zero = request(AlexNetwork::Mainnet);
        zero.min_dy = Some(0);
        assert_eq!(evaluate(&zero), Err(AlexPolicyRejection::ZeroMinimumOutput));
    }

    #[test]
    fn rejects_expired_and_stale_quotes() {
        let mut expired = request(AlexNetwork::Mainnet);
        expired.quote.expires_at_epoch_secs = 1_010;
        assert_eq!(evaluate(&expired), Err(AlexPolicyRejection::QuoteExpired));

        let mut stale = request(AlexNetwork::Mainnet);
        stale.quote.quoted_at_epoch_secs = 900;
        stale.quote.source.observed_at_epoch_secs = 900;
        stale.quote.expires_at_epoch_secs = 1_030;
        assert_eq!(evaluate(&stale), Err(AlexPolicyRejection::QuoteStale));
    }

    #[test]
    fn rejects_incoherent_quote_timestamp_ordering() {
        let mut observed_after_quote = request(AlexNetwork::Mainnet);
        observed_after_quote.quote.source.observed_at_epoch_secs = 1_001;
        assert_eq!(
            evaluate(&observed_after_quote),
            Err(AlexPolicyRejection::InvalidQuoteTimestampOrder)
        );

        let mut quoted_after_request = request(AlexNetwork::Mainnet);
        quoted_after_request.quote.quoted_at_epoch_secs = 1_006;
        assert_eq!(
            evaluate(&quoted_after_request),
            Err(AlexPolicyRejection::InvalidQuoteTimestampOrder)
        );

        let mut requested_after_expiry = request(AlexNetwork::Mainnet);
        requested_after_expiry.quote.expires_at_epoch_secs = 1_004;
        assert_eq!(
            evaluate(&requested_after_expiry),
            Err(AlexPolicyRejection::InvalidQuoteTimestampOrder)
        );
    }

    #[test]
    fn rejects_future_request_and_incoherent_evidence_ordering() {
        let mut future_request = request(AlexNetwork::Mainnet);
        future_request.requested_at_epoch_secs = 1_011;
        assert_eq!(
            evaluate(&future_request),
            Err(AlexPolicyRejection::RequestFromFuture)
        );

        let mut future_exposure = request(AlexNetwork::Mainnet);
        future_exposure.exposure.source.observed_at_epoch_secs = 1_006;
        assert_eq!(
            evaluate(&future_exposure),
            Err(AlexPolicyRejection::InvalidExposureTimestampOrder)
        );

        let mut future_venue = request(AlexNetwork::Mainnet);
        future_venue.venue.source.observed_at_epoch_secs = 1_006;
        assert_eq!(
            evaluate(&future_venue),
            Err(AlexPolicyRejection::InvalidVenueTimestampOrder)
        );
    }

    #[test]
    fn enforces_quote_exposure_and_config_freshness_boundaries() {
        let mut quote_at_limit = request(AlexNetwork::Mainnet);
        quote_at_limit.quote.source.observed_at_epoch_secs = 945;
        quote_at_limit.quote.quoted_at_epoch_secs = 945;
        assert!(evaluate(&quote_at_limit).is_ok());
        quote_at_limit.quote.source.observed_at_epoch_secs = 944;
        quote_at_limit.quote.quoted_at_epoch_secs = 944;
        assert_eq!(
            evaluate(&quote_at_limit),
            Err(AlexPolicyRejection::QuoteStale)
        );

        let mut exposure_at_limit = request(AlexNetwork::Mainnet);
        exposure_at_limit.exposure.source.observed_at_epoch_secs = 945;
        assert!(evaluate(&exposure_at_limit).is_ok());
        exposure_at_limit.exposure.source.observed_at_epoch_secs = 944;
        assert_eq!(
            evaluate(&exposure_at_limit),
            Err(AlexPolicyRejection::ExposureStale)
        );

        let mut venue_at_limit = request(AlexNetwork::Mainnet);
        venue_at_limit.venue.source.observed_at_epoch_secs = 945;
        assert!(evaluate(&venue_at_limit).is_ok());
        venue_at_limit.venue.source.observed_at_epoch_secs = 944;
        assert_eq!(
            evaluate(&venue_at_limit),
            Err(AlexPolicyRejection::VenueEvidenceStale)
        );
    }

    #[test]
    fn allows_equal_quote_observation_and_issue_time() {
        let mut boundary = request(AlexNetwork::Mainnet);
        boundary.quote.source.observed_at_epoch_secs = 1_000;
        boundary.quote.quoted_at_epoch_secs = 1_000;
        boundary.requested_at_epoch_secs = 1_000;
        boundary.quote.expires_at_epoch_secs = 1_011;
        assert!(policy(AlexNetwork::Mainnet)
            .evaluate(&boundary, 1_010)
            .is_ok());
    }

    #[test]
    fn rejects_stale_policy_config_and_wrong_code_hash() {
        let mut stale_policy = request(AlexNetwork::Mainnet);
        stale_policy.policy_revision = "policy-old".to_string();
        assert_eq!(
            evaluate(&stale_policy),
            Err(AlexPolicyRejection::StalePolicyRevision)
        );

        let mut stale_config = request(AlexNetwork::Mainnet);
        stale_config.venue.config_revision = "config-old".to_string();
        assert_eq!(
            evaluate(&stale_config),
            Err(AlexPolicyRejection::StaleConfigRevision)
        );

        let mut wrong_hash = request(AlexNetwork::Mainnet);
        wrong_hash.venue.helper_code_hash = "code-hash-old".to_string();
        assert_eq!(
            evaluate(&wrong_hash),
            Err(AlexPolicyRejection::WrongCodeHash)
        );
    }

    #[test]
    fn rejects_paused_or_unknown_admin_state() {
        let mut paused = request(AlexNetwork::Mainnet);
        paused.venue.admin_state = AlexAdminState::Paused;
        assert_eq!(evaluate(&paused), Err(AlexPolicyRejection::Paused));

        let mut unknown = request(AlexNetwork::Mainnet);
        unknown.venue.admin_state = AlexAdminState::Unknown;
        assert_eq!(
            evaluate(&unknown),
            Err(AlexPolicyRejection::UnknownAdminState)
        );
    }

    #[test]
    fn rejects_price_impact_and_exposure_breach() {
        let mut price_impact = request(AlexNetwork::Mainnet);
        price_impact.quote.price_impact_bps = 501;
        assert_eq!(
            evaluate(&price_impact),
            Err(AlexPolicyRejection::PriceImpactExceeded)
        );

        let mut exposure = request(AlexNetwork::Mainnet);
        exposure.exposure.after = 21;
        assert_eq!(
            evaluate(&exposure),
            Err(AlexPolicyRejection::ExposureCapExceeded)
        );
    }

    #[test]
    fn fixture_and_unverified_sources_are_shadow_only() {
        let mut fixture = request(AlexNetwork::Mainnet);
        fixture.quote.source.classification = AlexSourceClass::Fixture;
        let fixture_intent = evaluate(&fixture).unwrap();
        assert_eq!(fixture_intent.decision, AlexPolicyDecision::AllowShadow);
        assert_eq!(fixture_intent.status, AlexIntentStatus::ShadowOnly);
        assert!(!fixture_intent.status.is_settled_or_completed());

        let mut unverified = request(AlexNetwork::Mainnet);
        unverified.venue.source.classification = AlexSourceClass::Unverified;
        let unverified_intent = evaluate(&unverified).unwrap();
        assert_eq!(unverified_intent.decision, AlexPolicyDecision::AllowShadow);
        assert_eq!(unverified_intent.status, AlexIntentStatus::ShadowOnly);
        assert!(!unverified_intent.status.is_settled_or_completed());
    }

    #[test]
    fn intent_hash_is_deterministic_and_changes_with_canonical_fields() {
        let first = evaluate(&request(AlexNetwork::Mainnet)).unwrap();
        let second = evaluate(&request(AlexNetwork::Mainnet)).unwrap();
        assert_eq!(first.intent_hash, second.intent_hash);
        assert_eq!(first.compute_intent_hash(), first.intent_hash);

        let mut changed_request = request(AlexNetwork::Mainnet);
        changed_request.min_dy = Some(91);
        let changed = evaluate(&changed_request).unwrap();
        assert_ne!(first.intent_hash, changed.intent_hash);
    }

    #[test]
    fn policy_rejects_exposure_policy_above_safety_ceiling() {
        let mut invalid = policy(AlexNetwork::Mainnet);
        invalid.max_exposure_bps = ALEX_EXPOSURE_SAFETY_CEILING_BPS + 1;
        assert_eq!(
            invalid.evaluate(&request(AlexNetwork::Mainnet), 1_010),
            Err(AlexPolicyRejection::InvalidPolicyConfig)
        );
    }

    #[test]
    fn venue_manifest_verifies_exact_observed_tuple() {
        let verified = manifest(AlexNetwork::Mainnet).verify_at(1_010).unwrap();
        assert_eq!(verified.manifest().manifest_id, "alex-test-venue");
        verified.verify_at(1_010).unwrap();
    }

    #[test]
    fn venue_manifest_rejects_unknown_fields_and_unsupported_version() {
        let mut value = serde_json::to_value(manifest(AlexNetwork::Mainnet)).unwrap();
        value["unknown"] = serde_json::json!(true);
        assert!(serde_json::from_value::<AlexVenueManifest>(value).is_err());

        let mut unsupported = manifest(AlexNetwork::Mainnet);
        unsupported.manifest_version = "alex-venue-manifest-v2".to_string();
        assert_eq!(
            unsupported.verify_at(1_010),
            Err(AlexManifestRejection::UnsupportedVersion)
        );
    }

    #[test]
    fn venue_manifest_rejects_identity_time_and_source_failures() {
        let mut blank = manifest(AlexNetwork::Mainnet);
        blank.manifest_id = " ".to_string();
        assert_eq!(
            blank.verify_at(1_010),
            Err(AlexManifestRejection::BlankIdentity)
        );

        let mut future = manifest(AlexNetwork::Mainnet);
        future.valid_from_epoch_secs = 1_011;
        future.venue.source.observed_at_epoch_secs = 1_011;
        assert_eq!(
            future.verify_at(1_010),
            Err(AlexManifestRejection::FromFuture)
        );

        let mut expired = manifest(AlexNetwork::Mainnet);
        expired.expires_at_epoch_secs = 1_010;
        assert_eq!(
            expired.verify_at(1_010),
            Err(AlexManifestRejection::Expired)
        );

        let mut unverified = manifest(AlexNetwork::Mainnet);
        unverified.venue.source.classification = AlexSourceClass::Unverified;
        assert_eq!(
            unverified.verify_at(1_010),
            Err(AlexManifestRejection::VenueNotObserved)
        );
    }

    #[test]
    fn venue_manifest_enforces_observation_window_and_freshness() {
        let mut before_window = manifest(AlexNetwork::Mainnet);
        before_window.venue.source.observed_at_epoch_secs = 899;
        assert_eq!(
            before_window.verify_at(1_010),
            Err(AlexManifestRejection::VenueEvidenceOutsideValidityWindow)
        );

        let mut at_expiry = manifest(AlexNetwork::Mainnet);
        at_expiry.venue.source.observed_at_epoch_secs = at_expiry.expires_at_epoch_secs;
        assert_eq!(
            at_expiry.verify_at(1_010),
            Err(AlexManifestRejection::VenueEvidenceOutsideValidityWindow)
        );

        let mut at_age_limit = manifest(AlexNetwork::Mainnet);
        at_age_limit.venue.source.observed_at_epoch_secs = 950;
        assert!(at_age_limit.verify_at(1_010).is_ok());

        let mut stale = manifest(AlexNetwork::Mainnet);
        stale.venue.source.observed_at_epoch_secs = 949;
        assert_eq!(
            stale.verify_at(1_010),
            Err(AlexManifestRejection::VenueEvidenceStale)
        );
    }

    #[test]
    fn venue_manifest_rejects_revision_network_hash_and_allowlist_drift() {
        let mut revision = manifest(AlexNetwork::Mainnet);
        revision.manifest_revision = "manifest-r2".to_string();
        assert_eq!(
            revision.verify_at(1_010),
            Err(AlexManifestRejection::PolicyRevisionMismatch)
        );

        let mut network = manifest(AlexNetwork::Mainnet);
        network.venue.network = AlexNetwork::Testnet;
        assert_eq!(
            network.verify_at(1_010),
            Err(AlexManifestRejection::NetworkMismatch)
        );

        let mut config = manifest(AlexNetwork::Mainnet);
        config.venue.config_revision = "config-r2".to_string();
        assert_eq!(
            config.verify_at(1_010),
            Err(AlexManifestRejection::ConfigRevisionMismatch)
        );

        let mut hash = manifest(AlexNetwork::Mainnet);
        hash.venue.helper_code_hash = "code-hash-r2".to_string();
        assert_eq!(
            hash.verify_at(1_010),
            Err(AlexManifestRejection::HelperCodeHashMismatch)
        );

        let mut allowlist = manifest(AlexNetwork::Mainnet);
        allowlist.policy.allowed_venues[0].pool = AlexPoolRef::new(principal(
            AlexNetwork::Mainnet,
            "SP000000000000000000002Q6VF78.other-pool",
        ));
        assert_eq!(
            allowlist.verify_at(1_010),
            Err(AlexManifestRejection::VenueNotAllowed)
        );
    }
}
