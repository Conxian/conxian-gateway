//! Bitflow venue profile over the venue-neutral settlement contract.
//!
//! [`crate::venue`] owns the types, validation and policy logic. This module
//! supplies only the Bitflow-specific values.
//!
//! Bitflow is admitted to the registry (owner decision, 2026-11-30) on ethos
//! grounds: Bitcoin-anchored Stacks DEX, non-custodial, no token requirement for
//! us, 98.5% of Stacks DEX 24h volume at the time of review. Admission is not
//! activation: the gateway still ships no candidate manifest, so a preparation
//! request without operator-supplied, observed evidence stops at
//! `BITFLOW_VERIFICATION_REQUIRED`.
//!
//! Unlike ALEX, no `intent_version`, hash domain or dedupe prefix is claimed as
//! final here: the values below are Bitflow's own namespace so that intents from
//! the two venues can never collide in a reconciliation store.

use crate::venue::VenueProfile;

pub use crate::venue::{
    VenueAdminState as BitflowAdminState, VenueAllowlistEntry as BitflowVenueAllowlistEntry,
    VenueAssetRef as BitflowAssetRef, VenueExposureSnapshot as BitflowExposureSnapshot,
    VenueHelperRef as BitflowHelperRef, VenueIntentStatus as BitflowIntentStatus,
    VenueManifest as BitflowVenueManifest, VenueManifestRejection as BitflowManifestRejection,
    VenueNetwork as BitflowNetwork, VenuePolicy as BitflowSettlementPolicy,
    VenuePolicyDecision as BitflowPolicyDecision, VenuePolicyRejection as BitflowPolicyRejection,
    VenuePoolRef as BitflowPoolRef, VenuePrincipal as BitflowPrincipal,
    VenueQuoteSnapshot as BitflowQuoteSnapshot, VenueSettlementRequest as BitflowSettlementRequest,
    VenueSnapshot as BitflowVenueSnapshot, VenueSourceClass as BitflowSourceClass,
    VenueSourceSnapshot as BitflowSourceSnapshot,
    VenueUnsignedSettlementIntent as BitflowUnsignedSettlementIntent,
    VerifiedVenueManifest as VerifiedBitflowVenueManifest,
};

/// The only manifest version the Bitflow profile accepts.
pub const BITFLOW_VENUE_MANIFEST_VERSION: &str = "bitflow-venue-manifest-v1";

/// Bitflow's namespace on the shared exposure ceiling.
pub const BITFLOW_EXPOSURE_SAFETY_CEILING_BPS: u32 =
    crate::venue::VENUE_EXPOSURE_SAFETY_CEILING_BPS;

/// Everything that distinguishes Bitflow from another settlement venue.
///
/// The address prefixes are Stacks c32 prefixes, shared with ALEX because both
/// venues settle on Stacks; the profile keeps them explicit rather than assuming
/// a chain default.
pub const BITFLOW_VENUE_PROFILE: VenueProfile = VenueProfile {
    id: "bitflow",
    manifest_version: BITFLOW_VENUE_MANIFEST_VERSION,
    intent_version: "bitflow-unsigned-intent-v1",
    intent_hash_domain: b"conxian:bitflow:unsigned-intent:v1\0",
    intent_dedupe_prefix: "bitflow-intent-v1",
    mainnet_principal_prefix: "SP",
    testnet_principal_prefix: "ST",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_distinct_per_venue() {
        assert_ne!(
            BITFLOW_VENUE_PROFILE.manifest_version,
            crate::alex_settlement::ALEX_VENUE_PROFILE.manifest_version
        );
        assert_ne!(
            BITFLOW_VENUE_PROFILE.intent_hash_domain,
            crate::alex_settlement::ALEX_VENUE_PROFILE.intent_hash_domain
        );
        assert_ne!(
            BITFLOW_VENUE_PROFILE.intent_dedupe_prefix,
            crate::alex_settlement::ALEX_VENUE_PROFILE.intent_dedupe_prefix
        );
    }

    #[test]
    fn an_alex_manifest_is_rejected_by_the_bitflow_profile() {
        assert_ne!(
            BITFLOW_VENUE_PROFILE.manifest_version,
            crate::alex_settlement::ALEX_VENUE_MANIFEST_VERSION
        );
    }
}
