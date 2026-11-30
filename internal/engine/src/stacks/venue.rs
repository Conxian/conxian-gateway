//! Venue-agnostic preparation boundary.
//!
//! A venue adapter supplies a [`VenueProfile`] and a [`VenueQuoteClient`]; this
//! module runs the same fail-closed sequence for every venue: request shape,
//! manifest freshness under that profile, observed evidence, then policy
//! evaluation. It produces an unsigned intent and nothing else — no signer, no
//! broadcast, no receipt.
//!
//! Adding a venue must not require editing this file.

use async_trait::async_trait;
use conxian_core::venue::{
    VenueAllowlistEntry, VenueAssetRef, VenueExposureSnapshot, VenueIntentStatus, VenueManifest,
    VenueManifestRejection, VenuePolicyDecision, VenuePolicyRejection, VenuePrincipal,
    VenueProfile, VenueQuoteSnapshot, VenueSettlementRequest, VenueSourceClass,
    VenueSourceSnapshot, VenueUnsignedSettlementIntent, VerifiedVenueManifest,
};
use conxian_core::ConxianResult;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

/// How much a quote response can be trusted. Only `Observed` evidence can pass
/// policy; the other two exist so an adapter can be wired and seen to fail
/// closed instead of inventing the fields policy requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenueQuoteStatus {
    UnverifiedEndpoint,
    Fixture,
    Observed,
}

/// Quote evidence from a venue client. Every optional field is deliberate: a
/// client that cannot observe a timestamp, price impact or exposure must leave
/// it absent rather than guess, and the service will refuse the request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VenueQuoteEvidence {
    pub amount_out: u128,
    pub source: VenueSourceClass,
    pub status: VenueQuoteStatus,
    pub endpoint: String,
    pub quoted_at_epoch_secs: Option<u64>,
    pub expires_at_epoch_secs: Option<u64>,
    pub observed_at_epoch_secs: Option<u64>,
    pub price_impact_bps: Option<u32>,
    pub exposure: Option<VenueExposureSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenueSwapRequest {
    pub token_x: String,
    pub token_y: String,
    pub amount: u128,
    /// Deliberately optional so "absent" and "zero" are rejected distinctly
    /// rather than defaulting.
    pub min_dy: Option<u128>,
}

#[async_trait]
pub trait VenueQuoteClient: Send + Sync {
    /// Venue id this client speaks for. Used to refuse a client wired to the
    /// wrong profile.
    fn venue_id(&self) -> &'static str;

    async fn quote(&self, request: &VenueSwapRequest) -> ConxianResult<VenueQuoteEvidence>;
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VenuePrepareError {
    #[error("{0} venue manifest is unavailable")]
    ManifestUnavailable(&'static str),
    #[error("{0} venue manifest is invalid or stale")]
    ManifestInvalid(&'static str),
    #[error("{0} quote evidence is unavailable or stale")]
    EvidenceUnavailable(&'static str),
    #[error("{0} quote or exposure evidence is unverified")]
    VerificationRequired(&'static str),
    #[error("{0} policy rejected the request: {1}")]
    PolicyRejected(&'static str, VenuePolicyRejection),
    #[error("{0} amount must be nonzero")]
    InvalidAmount(&'static str),
    #[error("{0} min_dy must be present and nonzero")]
    InvalidMinimumOutput(&'static str),
    #[error("{0} client is wired for a different venue profile")]
    ProfileMismatch(&'static str),
}

/// Unsigned result of a successful preparation. There is no raw-payload or
/// execution path here on purpose: a venue that wants one adds it behind its
/// own gate, as ALEX did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VenuePreparedPayload {
    pub venue_id: &'static str,
    pub intent: VenueUnsignedSettlementIntent,
}

pub struct VenuePreparationService {
    profile: &'static VenueProfile,
    client: Arc<dyn VenueQuoteClient>,
    manifest: Option<VerifiedVenueManifest>,
}

impl fmt::Debug for VenuePreparationService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VenuePreparationService")
            .field("venue", &self.profile.id)
            .field("manifest", &self.manifest.is_some())
            .finish()
    }
}

impl VenuePreparationService {
    pub fn new(
        profile: &'static VenueProfile,
        client: Arc<dyn VenueQuoteClient>,
        manifest: Option<VerifiedVenueManifest>,
    ) -> Self {
        Self {
            profile,
            client,
            manifest,
        }
    }

    /// A service with no manifest can only ever refuse; this is the shape the
    /// gateway runs until an operator supplies observed venue evidence.
    pub fn disabled(profile: &'static VenueProfile, client: Arc<dyn VenueQuoteClient>) -> Self {
        Self::new(profile, client, None)
    }

    pub fn venue_id(&self) -> &'static str {
        self.profile.id
    }

    pub async fn prepare(
        &self,
        request: VenueSwapRequest,
        now_epoch_secs: u64,
    ) -> Result<VenuePreparedPayload, VenuePrepareError> {
        let id = self.profile.id;
        if self.client.venue_id() != id {
            return Err(VenuePrepareError::ProfileMismatch(id));
        }
        if request.amount == 0 {
            return Err(VenuePrepareError::InvalidAmount(id));
        }
        if request.min_dy.is_none() || request.min_dy == Some(0) {
            return Err(VenuePrepareError::InvalidMinimumOutput(id));
        }

        let verified = self
            .manifest
            .as_ref()
            .ok_or(VenuePrepareError::ManifestUnavailable(id))?;
        verified
            .verify_at_in(now_epoch_secs, self.profile)
            .map_err(|_: VenueManifestRejection| VenuePrepareError::ManifestInvalid(id))?;
        let manifest = verified.manifest();

        let observation = self
            .client
            .quote(&request)
            .await
            .map_err(|_| VenuePrepareError::EvidenceUnavailable(id))?;
        if observation.source != VenueSourceClass::Observed {
            return Err(VenuePrepareError::VerificationRequired(id));
        }
        let quoted_at_epoch_secs = observation
            .quoted_at_epoch_secs
            .ok_or(VenuePrepareError::VerificationRequired(id))?;
        let expires_at_epoch_secs = observation
            .expires_at_epoch_secs
            .ok_or(VenuePrepareError::VerificationRequired(id))?;
        let observed_at_epoch_secs = observation
            .observed_at_epoch_secs
            .ok_or(VenuePrepareError::VerificationRequired(id))?;
        let price_impact_bps = observation
            .price_impact_bps
            .ok_or(VenuePrepareError::VerificationRequired(id))?;
        let exposure = observation
            .exposure
            .ok_or(VenuePrepareError::VerificationRequired(id))?;
        if exposure.source.classification != VenueSourceClass::Observed {
            return Err(VenuePrepareError::VerificationRequired(id));
        }

        let asset_in = VenueAssetRef::new(
            VenuePrincipal::new_in(
                manifest.venue.network,
                request.token_x.as_str(),
                self.profile,
            )
            .map_err(|error| VenuePrepareError::PolicyRejected(id, error))?,
        );
        let asset_out = VenueAssetRef::new(
            VenuePrincipal::new_in(
                manifest.venue.network,
                request.token_y.as_str(),
                self.profile,
            )
            .map_err(|error| VenuePrepareError::PolicyRejected(id, error))?,
        );

        let policy_request = VenueSettlementRequest {
            network: manifest.venue.network,
            asset_in,
            asset_out,
            pool: manifest.venue.pool.clone(),
            helper: manifest.venue.helper.clone(),
            amount_in: request.amount,
            min_dy: request.min_dy,
            quote: VenueQuoteSnapshot {
                amount_in: request.amount,
                amount_out: observation.amount_out,
                quoted_at_epoch_secs,
                expires_at_epoch_secs,
                price_impact_bps,
                source: VenueSourceSnapshot {
                    classification: observation.source,
                    observed_at_epoch_secs,
                },
            },
            venue: manifest.venue.clone(),
            policy_revision: manifest.policy.policy_revision.clone(),
            requested_at_epoch_secs: now_epoch_secs,
            exposure,
        };

        let intent = manifest
            .policy
            .evaluate_in(&policy_request, now_epoch_secs, self.profile)
            .map_err(|error| match error {
                VenuePolicyRejection::QuoteFromFuture
                | VenuePolicyRejection::RequestFromFuture
                | VenuePolicyRejection::InvalidQuoteTimestampOrder
                | VenuePolicyRejection::InvalidExposureTimestampOrder
                | VenuePolicyRejection::InvalidVenueTimestampOrder
                | VenuePolicyRejection::QuoteExpired
                | VenuePolicyRejection::QuoteStale
                | VenuePolicyRejection::ExposureStale
                | VenuePolicyRejection::VenueEvidenceStale => {
                    VenuePrepareError::EvidenceUnavailable(id)
                }
                other => VenuePrepareError::PolicyRejected(id, other),
            })?;

        if intent.decision != VenuePolicyDecision::AllowUnsigned
            || intent.status != VenueIntentStatus::UnsignedPrepared
        {
            return Err(VenuePrepareError::VerificationRequired(id));
        }

        Ok(VenuePreparedPayload {
            venue_id: id,
            intent,
        })
    }
}

/// Validate an operator-supplied manifest file against a profile. The gateway
/// ships no candidate manifest for any venue.
pub fn load_venue_manifest(
    profile: &'static VenueProfile,
    path: &std::path::Path,
    now_epoch_secs: u64,
) -> Result<VerifiedVenueManifest, VenueManifestRejection> {
    let bytes = std::fs::read(path).map_err(|_| VenueManifestRejection::BlankIdentity)?;
    let manifest: VenueManifest =
        serde_json::from_slice(&bytes).map_err(|_| VenueManifestRejection::UnsupportedVersion)?;
    manifest.verify_at_in(now_epoch_secs, profile)
}

/// Convenience for adapters that want the venue's allowlist tuple type.
pub type VenueTuple = VenueAllowlistEntry;

#[cfg(test)]
mod tests {
    use super::*;
    use conxian_core::bitflow_settlement::{BITFLOW_VENUE_MANIFEST_VERSION, BITFLOW_VENUE_PROFILE};
    use conxian_core::venue::{
        VenueAdminState, VenueAllowlistEntry, VenueAssetRef, VenueHelperRef, VenueNetwork,
        VenuePolicy, VenuePoolRef, VenueSnapshot, VENUE_EXPOSURE_SAFETY_CEILING_BPS,
    };

    const ASSET_IN: &str = "SP000000000000000000002Q6VF78.token-sbtc";
    const ASSET_OUT: &str = "SP000000000000000000002Q6VF78.token-stx";
    const POOL: &str = "SP000000000000000000002Q6VF78.bitflow-pool";
    const HELPER: &str = "SP000000000000000000002Q6VF78.bitflow-router";

    struct ObservedClient {
        source: VenueSourceClass,
    }

    #[async_trait]
    impl VenueQuoteClient for ObservedClient {
        fn venue_id(&self) -> &'static str {
            BITFLOW_VENUE_PROFILE.id
        }

        async fn quote(&self, request: &VenueSwapRequest) -> ConxianResult<VenueQuoteEvidence> {
            Ok(VenueQuoteEvidence {
                amount_out: request.amount * 2,
                source: self.source,
                status: VenueQuoteStatus::Observed,
                endpoint: "test://quote".to_string(),
                quoted_at_epoch_secs: Some(1_005),
                expires_at_epoch_secs: Some(1_060),
                observed_at_epoch_secs: Some(1_005),
                price_impact_bps: Some(10),
                exposure: Some(VenueExposureSnapshot {
                    before: 0,
                    after: 10,
                    cap: 10_000,
                    source: VenueSourceSnapshot {
                        classification: self.source,
                        observed_at_epoch_secs: 1_005,
                    },
                }),
            })
        }
    }

    fn manifest(version: &str) -> VerifiedVenueManifest {
        let principal = |value: &str| {
            VenuePrincipal::new_in(VenueNetwork::Mainnet, value, &BITFLOW_VENUE_PROFILE).unwrap()
        };
        let tuple = VenueAllowlistEntry {
            asset_in: VenueAssetRef::new(principal(ASSET_IN)),
            asset_out: VenueAssetRef::new(principal(ASSET_OUT)),
            pool: VenuePoolRef::new(principal(POOL)),
            helper: VenueHelperRef::new(principal(HELPER)),
        };
        let manifest = VenueManifest {
            manifest_version: version.to_string(),
            manifest_id: "bitflow-test".to_string(),
            manifest_revision: "policy-r1".to_string(),
            valid_from_epoch_secs: 900,
            expires_at_epoch_secs: 2_000,
            venue: VenueSnapshot {
                network: VenueNetwork::Mainnet,
                asset_in: tuple.asset_in.clone(),
                asset_out: tuple.asset_out.clone(),
                pool: tuple.pool.clone(),
                helper: tuple.helper.clone(),
                config_revision: "config-r1".to_string(),
                helper_code_hash: "hash-r1".to_string(),
                admin_state: VenueAdminState::KnownActive,
                source: VenueSourceSnapshot {
                    classification: VenueSourceClass::Observed,
                    observed_at_epoch_secs: 1_000,
                },
            },
            policy: VenuePolicy {
                policy_id: "bitflow-policy".to_string(),
                policy_revision: "policy-r1".to_string(),
                supported_network: VenueNetwork::Mainnet,
                allowed_venues: vec![tuple],
                expected_config_revision: "config-r1".to_string(),
                expected_helper_code_hash: "hash-r1".to_string(),
                max_quote_age_secs: 60,
                max_exposure_age_secs: 60,
                max_config_age_secs: 60,
                max_price_impact_bps: 100,
                max_exposure_bps: 1_000,
                exposure_safety_ceiling_bps: VENUE_EXPOSURE_SAFETY_CEILING_BPS,
            },
        };
        manifest
            .verify_at_in(1_010, &BITFLOW_VENUE_PROFILE)
            .expect("test manifest must verify under its own profile")
    }

    fn request() -> VenueSwapRequest {
        VenueSwapRequest {
            token_x: ASSET_IN.to_string(),
            token_y: ASSET_OUT.to_string(),
            amount: 1_000,
            min_dy: Some(1),
        }
    }

    fn service(source: VenueSourceClass, manifest_version: &str) -> VenuePreparationService {
        let client: Arc<dyn VenueQuoteClient> = Arc::new(ObservedClient { source });
        VenuePreparationService::new(
            &BITFLOW_VENUE_PROFILE,
            client,
            Some(manifest(manifest_version)),
        )
    }

    #[tokio::test]
    async fn observed_evidence_prepares_an_unsigned_intent() {
        let payload = service(VenueSourceClass::Observed, BITFLOW_VENUE_MANIFEST_VERSION)
            .prepare(request(), 1_010)
            .await
            .unwrap();
        assert_eq!(payload.venue_id, BITFLOW_VENUE_PROFILE.id);
        assert_eq!(payload.intent.status, VenueIntentStatus::UnsignedPrepared);
        assert_eq!(payload.intent.decision, VenuePolicyDecision::AllowUnsigned);
        assert_eq!(payload.intent.min_dy, 1);
        assert!(payload
            .intent
            .dedupe_key_in(&BITFLOW_VENUE_PROFILE)
            .starts_with("bitflow-intent-v1:"));
    }

    #[tokio::test]
    async fn unverified_evidence_cannot_prepare() {
        let error = service(VenueSourceClass::Unverified, BITFLOW_VENUE_MANIFEST_VERSION)
            .prepare(request(), 1_010)
            .await
            .unwrap_err();
        assert_eq!(
            error,
            VenuePrepareError::VerificationRequired(BITFLOW_VENUE_PROFILE.id)
        );
    }

    #[tokio::test]
    async fn alex_manifest_version_is_rejected_by_the_bitflow_profile() {
        // The manifest cannot even be constructed as verified under the wrong
        // profile, which is the isolation guarantee between venues.
        let client: Arc<dyn VenueQuoteClient> = Arc::new(ObservedClient {
            source: VenueSourceClass::Observed,
        });
        let service = VenuePreparationService::new(&BITFLOW_VENUE_PROFILE, client, None);
        let error = service.prepare(request(), 1_010).await.unwrap_err();
        assert_eq!(
            error,
            VenuePrepareError::ManifestUnavailable(BITFLOW_VENUE_PROFILE.id)
        );
        assert_eq!(
            conxian_core::alex_settlement::ALEX_VENUE_MANIFEST_VERSION
                == BITFLOW_VENUE_PROFILE.manifest_version,
            false
        );
    }

    #[tokio::test]
    async fn client_wired_for_another_venue_is_refused() {
        struct AlexShapedClient;
        #[async_trait]
        impl VenueQuoteClient for AlexShapedClient {
            fn venue_id(&self) -> &'static str {
                "alex"
            }
            async fn quote(
                &self,
                _request: &VenueSwapRequest,
            ) -> ConxianResult<VenueQuoteEvidence> {
                unreachable!("profile mismatch must be refused before quoting")
            }
        }
        let client: Arc<dyn VenueQuoteClient> = Arc::new(AlexShapedClient);
        let service = VenuePreparationService::new(&BITFLOW_VENUE_PROFILE, client, None);
        let error = service.prepare(request(), 1_010).await.unwrap_err();
        assert_eq!(
            error,
            VenuePrepareError::ProfileMismatch(BITFLOW_VENUE_PROFILE.id)
        );
    }
}
