//! Typed, fail-closed venue settlement-intent policy boundary.
//!
//! This module is the *venue-neutral* contract: manifests, snapshots, policy
//! evaluation, and unsigned intents. Nothing here knows which venue is being
//! settled; a venue is described by a [`VenueProfile`] supplied by the module
//! that owns it (see `alex_settlement` for the ALEX profile).
//!
//! This module deliberately stops before signing, broadcasting, custody, and
//! reconciliation. It validates exact network-qualified identifiers and
//! produces an unsigned intent plus a deterministic hash that can become the
//! key for later persistence/reconciliation. The hash alone is not replay
//! prevention because this slice has no persistence.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// A venue's identity and the few values that are genuinely venue-specific.
///
/// Everything venue-agnostic lives in the types below; a profile supplies only
/// the strings and address prefixes that distinguish one settlement venue from
/// another. Adding a venue must not require editing this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VenueProfile {
    /// Stable short id, e.g. `alex`. Used in logs and diagnostics only.
    pub id: &'static str,
    /// `manifest_version` value this profile accepts.
    pub manifest_version: &'static str,
    /// `intent_version` stamped on unsigned intents.
    pub intent_version: &'static str,
    /// Domain separator for the intent hash.
    pub intent_hash_domain: &'static [u8],
    /// Prefix for the reconciliation dedupe key.
    pub intent_dedupe_prefix: &'static str,
    /// Address prefix for mainnet principals.
    pub mainnet_principal_prefix: &'static str,
    /// Address prefix for testnet principals.
    pub testnet_principal_prefix: &'static str,
}

impl VenueProfile {
    pub const fn principal_prefix(&self, network: VenueNetwork) -> &'static str {
        match network {
            VenueNetwork::Mainnet => self.mainnet_principal_prefix,
            VenueNetwork::Testnet => self.testnet_principal_prefix,
        }
    }
}

/// Upper bound on any policy's exposure cap. A concrete policy must still set
/// `max_exposure_bps`; this is only the ceiling that bounds it.
pub const VENUE_EXPOSURE_SAFETY_CEILING_BPS: u32 = 2_000;

/// The settlement networks a venue profile may accept. Chain naming is the
/// profile's business, not this module's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VenueNetwork {
    Mainnet,
    Testnet,
}

impl VenueNetwork {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mainnet => "mainnet",
            Self::Testnet => "testnet",
        }
    }
}

/// Classification of the source used to construct a quote or venue
/// snapshot. Only observed data can produce an unsigned-preparation status;
/// fixture and unverified data are explicitly shadow-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VenueSourceClass {
    Observed,
    Fixture,
    Unverified,
}

impl VenueSourceClass {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Fixture => "fixture",
            Self::Unverified => "unverified",
        }
    }
}

/// Minimal source metadata. References, credentials, and PII are intentionally
/// not carried by the intent contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueSourceSnapshot {
    pub classification: VenueSourceClass,
    pub observed_at_epoch_secs: u64,
}

/// A network-qualified exact Stacks principal.
///
/// The constructor validates the network prefix and principal shape, while
/// policy evaluation also compares the value against an exact allowlist. A
/// ticker such as `sBTC` or `STX` is never accepted as an asset reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenuePrincipal {
    pub network: VenueNetwork,
    pub value: String,
}

impl VenuePrincipal {
    pub fn new_in(
        network: VenueNetwork,
        value: impl Into<String>,
        profile: &VenueProfile,
    ) -> Result<Self, VenuePolicyRejection> {
        let principal = Self {
            network,
            value: value.into(),
        };
        principal.validate_in(profile)?;
        Ok(principal)
    }

    pub fn validate_in(&self, profile: &VenueProfile) -> Result<(), VenuePolicyRejection> {
        validate_principal(self.network, &self.value, profile)
    }

    pub fn address(&self) -> &str {
        self.value
            .split_once('.')
            .map(|(address, _)| address)
            .unwrap_or(&self.value)
    }

    pub fn contract_name(&self) -> Option<&str> {
        self.value.split_once('.').map(|(_, contract)| contract)
    }
}

fn validate_principal(
    network: VenueNetwork,
    value: &str,
    profile: &VenueProfile,
) -> Result<(), VenuePolicyRejection> {
    if value.is_empty() || value.trim() != value {
        return Err(VenuePolicyRejection::MalformedPrincipal);
    }

    let mut parts = value.split('.');
    let address = parts.next().unwrap_or_default();
    let contract = parts.next();
    if parts.next().is_some() {
        return Err(VenuePolicyRejection::MalformedPrincipal);
    }

    // Chain addresses vary in length when leading zeroes are present, but are
    // materially longer than a ticker or short identifier. Exact allowlisting
    // remains the authoritative deployment check.
    if address.len() < 20
        || address.len() > 42
        || !address.starts_with(profile.principal_prefix(network))
        || !address
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(VenuePolicyRejection::MalformedPrincipal);
    }

    if let Some(contract) = contract {
        if contract.is_empty()
            || contract.len() > 128
            || !contract
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || !contract
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphabetic())
        {
            return Err(VenuePolicyRejection::MalformedPrincipal);
        }
    }

    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueAssetRef {
    pub principal: VenuePrincipal,
}

impl VenueAssetRef {
    pub fn new(principal: VenuePrincipal) -> Self {
        Self { principal }
    }

    fn validate_in(&self, profile: &VenueProfile) -> Result<(), VenuePolicyRejection> {
        self.principal.validate_in(profile)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenuePoolRef {
    pub principal: VenuePrincipal,
}

impl VenuePoolRef {
    pub fn new(principal: VenuePrincipal) -> Self {
        Self { principal }
    }

    fn validate_in(&self, profile: &VenueProfile) -> Result<(), VenuePolicyRejection> {
        self.principal.validate_in(profile)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueHelperRef {
    pub principal: VenuePrincipal,
}

impl VenueHelperRef {
    pub fn new(principal: VenuePrincipal) -> Self {
        Self { principal }
    }

    fn validate_in(&self, profile: &VenueProfile) -> Result<(), VenuePolicyRejection> {
        self.principal.validate_in(profile)?;
        if self.principal.contract_name().is_none() {
            return Err(VenuePolicyRejection::MalformedPrincipal);
        }
        Ok(())
    }
}

/// One exact asset pair/pool/helper tuple allowed by policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueAllowlistEntry {
    pub asset_in: VenueAssetRef,
    pub asset_out: VenueAssetRef,
    pub pool: VenuePoolRef,
    pub helper: VenueHelperRef,
}

impl VenueAllowlistEntry {
    fn validate_in(
        &self,
        network: VenueNetwork,
        profile: &VenueProfile,
    ) -> Result<(), VenuePolicyRejection> {
        self.asset_in.validate_in(profile)?;
        self.asset_out.validate_in(profile)?;
        self.pool.validate_in(profile)?;
        self.helper.validate_in(profile)?;

        for principal_network in [
            self.asset_in.principal.network,
            self.asset_out.principal.network,
            self.pool.principal.network,
            self.helper.principal.network,
        ] {
            if principal_network != network {
                return Err(VenuePolicyRejection::NetworkMismatch);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenueAdminState {
    KnownActive,
    Paused,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueSnapshot {
    pub network: VenueNetwork,
    pub asset_in: VenueAssetRef,
    pub asset_out: VenueAssetRef,
    pub pool: VenuePoolRef,
    pub helper: VenueHelperRef,
    pub config_revision: String,
    pub helper_code_hash: String,
    pub admin_state: VenueAdminState,
    pub source: VenueSourceSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueQuoteSnapshot {
    pub amount_in: u128,
    pub amount_out: u128,
    pub quoted_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
    pub price_impact_bps: u32,
    pub source: VenueSourceSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueExposureSnapshot {
    pub before: u128,
    pub after: u128,
    pub cap: u128,
    pub source: VenueSourceSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenueSettlementRequest {
    pub network: VenueNetwork,
    pub asset_in: VenueAssetRef,
    pub asset_out: VenueAssetRef,
    pub pool: VenuePoolRef,
    pub helper: VenueHelperRef,
    pub amount_in: u128,
    /// Optional at the conversion boundary so missing and zero values can be
    /// rejected distinctly instead of receiving a default.
    pub min_dy: Option<u128>,
    pub quote: VenueQuoteSnapshot,
    pub venue: VenueSnapshot,
    pub policy_revision: String,
    pub requested_at_epoch_secs: u64,
    pub exposure: VenueExposureSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenuePolicy {
    pub policy_id: String,
    pub policy_revision: String,
    pub supported_network: VenueNetwork,
    pub allowed_venues: Vec<VenueAllowlistEntry>,
    pub expected_config_revision: String,
    pub expected_helper_code_hash: String,
    pub max_quote_age_secs: u64,
    pub max_exposure_age_secs: u64,
    pub max_config_age_secs: u64,
    pub max_price_impact_bps: u32,
    pub max_exposure_bps: u32,
    #[serde(default = "default_exposure_safety_ceiling_bps")]
    pub exposure_safety_ceiling_bps: u32,
}

const fn default_exposure_safety_ceiling_bps() -> u32 {
    VENUE_EXPOSURE_SAFETY_CEILING_BPS
}

/// Operator-supplied, exact venue snapshot and policy. The gateway ships no
/// candidate manifest and never infers principals from tickers or network
/// defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueManifest {
    pub manifest_version: String,
    pub manifest_id: String,
    pub manifest_revision: String,
    pub valid_from_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
    pub venue: VenueSnapshot,
    pub policy: VenuePolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedVenueManifest {
    manifest: VenueManifest,
}

impl VerifiedVenueManifest {
    pub fn manifest(&self) -> &VenueManifest {
        &self.manifest
    }

    pub fn verify_at_in(
        &self,
        now_epoch_secs: u64,
        profile: &VenueProfile,
    ) -> Result<(), VenueManifestRejection> {
        self.manifest
            .verify_at_in(now_epoch_secs, profile)
            .map(|_| ())
    }
}

impl VenueManifest {
    pub fn verify_at_in(
        &self,
        now_epoch_secs: u64,
        profile: &VenueProfile,
    ) -> Result<VerifiedVenueManifest, VenueManifestRejection> {
        if self.manifest_version != profile.manifest_version {
            return Err(VenueManifestRejection::UnsupportedVersion);
        }
        if self.manifest_id.trim().is_empty() || self.manifest_revision.trim().is_empty() {
            return Err(VenueManifestRejection::BlankIdentity);
        }
        if self.valid_from_epoch_secs >= self.expires_at_epoch_secs {
            return Err(VenueManifestRejection::InvalidValidityWindow);
        }
        if self.venue.source.observed_at_epoch_secs < self.valid_from_epoch_secs
            || self.venue.source.observed_at_epoch_secs >= self.expires_at_epoch_secs
        {
            return Err(VenueManifestRejection::VenueEvidenceOutsideValidityWindow);
        }
        if self.valid_from_epoch_secs > now_epoch_secs
            || self.venue.source.observed_at_epoch_secs > now_epoch_secs
        {
            return Err(VenueManifestRejection::FromFuture);
        }
        if self.expires_at_epoch_secs <= now_epoch_secs {
            return Err(VenueManifestRejection::Expired);
        }
        if self.venue.source.classification != VenueSourceClass::Observed {
            return Err(VenueManifestRejection::VenueNotObserved);
        }
        if self.policy.policy_revision != self.manifest_revision {
            return Err(VenueManifestRejection::PolicyRevisionMismatch);
        }
        self.policy
            .validate_in(profile)
            .map_err(VenueManifestRejection::InvalidPolicy)?;
        let venue_age = now_epoch_secs
            .checked_sub(self.venue.source.observed_at_epoch_secs)
            .ok_or(VenueManifestRejection::FromFuture)?;
        if venue_age > self.policy.max_config_age_secs {
            return Err(VenueManifestRejection::VenueEvidenceStale);
        }
        if self.policy.supported_network != self.venue.network {
            return Err(VenueManifestRejection::NetworkMismatch);
        }

        let exact_venue = VenueAllowlistEntry {
            asset_in: self.venue.asset_in.clone(),
            asset_out: self.venue.asset_out.clone(),
            pool: self.venue.pool.clone(),
            helper: self.venue.helper.clone(),
        };
        exact_venue
            .validate_in(self.venue.network, profile)
            .map_err(|_| VenueManifestRejection::NetworkMismatch)?;

        if self.policy.expected_config_revision != self.venue.config_revision {
            return Err(VenueManifestRejection::ConfigRevisionMismatch);
        }
        if self.policy.expected_helper_code_hash != self.venue.helper_code_hash {
            return Err(VenueManifestRejection::HelperCodeHashMismatch);
        }
        if !self.policy.allowed_venues.contains(&exact_venue) {
            return Err(VenueManifestRejection::VenueNotAllowed);
        }

        Ok(VerifiedVenueManifest {
            manifest: self.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenueManifestRejection {
    #[error("unsupported manifest version")]
    UnsupportedVersion,
    #[error("manifest identity or revision is blank")]
    BlankIdentity,
    #[error("manifest validity window is invalid")]
    InvalidValidityWindow,
    #[error("venue evidence falls outside the manifest validity window")]
    VenueEvidenceOutsideValidityWindow,
    #[error("manifest or venue evidence is from the future")]
    FromFuture,
    #[error("manifest is expired")]
    Expired,
    #[error("venue evidence is stale")]
    VenueEvidenceStale,
    #[error("venue evidence is not observed")]
    VenueNotObserved,
    #[error("manifest and policy revisions do not match")]
    PolicyRevisionMismatch,
    #[error("manifest policy is invalid: {0}")]
    InvalidPolicy(VenuePolicyRejection),
    #[error("manifest venue network does not match policy")]
    NetworkMismatch,
    #[error("manifest venue configuration revision does not match policy")]
    ConfigRevisionMismatch,
    #[error("manifest helper code hash does not match policy")]
    HelperCodeHashMismatch,
    #[error("manifest policy does not allow the exact venue tuple")]
    VenueNotAllowed,
}

impl VenuePolicy {
    pub fn evaluate_in(
        &self,
        request: &VenueSettlementRequest,
        now_epoch_secs: u64,
        profile: &VenueProfile,
    ) -> Result<VenueUnsignedSettlementIntent, VenuePolicyRejection> {
        self.validate_in(profile)?;

        if request.network != self.supported_network {
            return Err(VenuePolicyRejection::UnsupportedNetwork);
        }
        if request.policy_revision != self.policy_revision {
            return Err(VenuePolicyRejection::StalePolicyRevision);
        }

        validate_request_principals(request, profile)?;
        if request.venue.asset_in != request.asset_in
            || request.venue.asset_out != request.asset_out
            || request.venue.pool != request.pool
            || request.venue.helper != request.helper
        {
            return Err(VenuePolicyRejection::VenueSnapshotMismatch);
        }
        self.validate_allowlist(request)?;

        if request.amount_in == 0 {
            return Err(VenuePolicyRejection::InvalidAmount);
        }

        let min_dy = request
            .min_dy
            .ok_or(VenuePolicyRejection::MissingMinimumOutput)?;
        if min_dy == 0 {
            return Err(VenuePolicyRejection::ZeroMinimumOutput);
        }

        if request.quote.amount_in != request.amount_in {
            return Err(VenuePolicyRejection::QuoteAmountMismatch);
        }
        if request.requested_at_epoch_secs > now_epoch_secs {
            return Err(VenuePolicyRejection::RequestFromFuture);
        }
        if request.quote.source.observed_at_epoch_secs > request.quote.quoted_at_epoch_secs
            || request.quote.quoted_at_epoch_secs > request.requested_at_epoch_secs
            || request.requested_at_epoch_secs > request.quote.expires_at_epoch_secs
        {
            return Err(VenuePolicyRejection::InvalidQuoteTimestampOrder);
        }
        if request.exposure.source.observed_at_epoch_secs > request.requested_at_epoch_secs {
            return Err(VenuePolicyRejection::InvalidExposureTimestampOrder);
        }
        if request.venue.source.observed_at_epoch_secs > request.requested_at_epoch_secs {
            return Err(VenuePolicyRejection::InvalidVenueTimestampOrder);
        }
        if request.quote.expires_at_epoch_secs <= now_epoch_secs {
            return Err(VenuePolicyRejection::QuoteExpired);
        }
        let quote_age = request
            .requested_at_epoch_secs
            .checked_sub(request.quote.source.observed_at_epoch_secs)
            .ok_or(VenuePolicyRejection::InvalidQuoteTimestampOrder)?;
        if quote_age > self.max_quote_age_secs {
            return Err(VenuePolicyRejection::QuoteStale);
        }
        let exposure_age = request
            .requested_at_epoch_secs
            .checked_sub(request.exposure.source.observed_at_epoch_secs)
            .ok_or(VenuePolicyRejection::InvalidExposureTimestampOrder)?;
        if exposure_age > self.max_exposure_age_secs {
            return Err(VenuePolicyRejection::ExposureStale);
        }
        let venue_age = request
            .requested_at_epoch_secs
            .checked_sub(request.venue.source.observed_at_epoch_secs)
            .ok_or(VenuePolicyRejection::InvalidVenueTimestampOrder)?;
        if venue_age > self.max_config_age_secs {
            return Err(VenuePolicyRejection::VenueEvidenceStale);
        }
        if min_dy > request.quote.amount_out {
            return Err(VenuePolicyRejection::MinimumOutputExceedsQuote);
        }

        if request.venue.config_revision != self.expected_config_revision {
            return Err(VenuePolicyRejection::StaleConfigRevision);
        }
        if request.venue.helper_code_hash != self.expected_helper_code_hash {
            return Err(VenuePolicyRejection::WrongCodeHash);
        }

        match request.venue.admin_state {
            VenueAdminState::KnownActive => {}
            VenueAdminState::Paused => return Err(VenuePolicyRejection::Paused),
            VenueAdminState::Unknown => return Err(VenuePolicyRejection::UnknownAdminState),
        }

        if request.quote.price_impact_bps > self.max_price_impact_bps {
            return Err(VenuePolicyRejection::PriceImpactExceeded);
        }

        if request.exposure.cap == 0 {
            return Err(VenuePolicyRejection::InvalidExposureCap);
        }
        let exposure_after_bps = request
            .exposure
            .after
            .checked_mul(10_000)
            .ok_or(VenuePolicyRejection::InvalidExposureCap)?;
        let allowed_exposure = request
            .exposure
            .cap
            .checked_mul(self.max_exposure_bps as u128)
            .ok_or(VenuePolicyRejection::InvalidExposureCap)?;
        if exposure_after_bps > allowed_exposure {
            return Err(VenuePolicyRejection::ExposureCapExceeded);
        }

        let decision = if request.quote.source.classification == VenueSourceClass::Observed
            && request.exposure.source.classification == VenueSourceClass::Observed
            && request.venue.source.classification == VenueSourceClass::Observed
        {
            VenuePolicyDecision::AllowUnsigned
        } else {
            VenuePolicyDecision::AllowShadow
        };
        let status = match decision {
            VenuePolicyDecision::AllowUnsigned => VenueIntentStatus::UnsignedPrepared,
            VenuePolicyDecision::AllowShadow => VenueIntentStatus::ShadowOnly,
            VenuePolicyDecision::Reject(_) => {
                unreachable!("rejected decisions do not build intents")
            }
        };

        let mut intent = VenueUnsignedSettlementIntent {
            intent_version: profile.intent_version.to_string(),
            policy_id: self.policy_id.clone(),
            policy_revision: self.policy_revision.clone(),
            network: request.network,
            asset_in: request.asset_in.clone(),
            asset_out: request.asset_out.clone(),
            pool: request.pool.clone(),
            helper: request.helper.clone(),
            amount_in: request.amount_in,
            min_dy,
            quote: request.quote.clone(),
            venue: request.venue.clone(),
            requested_at_epoch_secs: request.requested_at_epoch_secs,
            expires_at_epoch_secs: request.quote.expires_at_epoch_secs,
            exposure: request.exposure.clone(),
            decision,
            status,
            intent_hash: String::new(),
        };
        intent.intent_hash = intent.compute_intent_hash_in(profile);
        Ok(intent)
    }

    fn validate_in(&self, profile: &VenueProfile) -> Result<(), VenuePolicyRejection> {
        if self.policy_id.trim().is_empty()
            || self.policy_revision.trim().is_empty()
            || self.expected_config_revision.trim().is_empty()
            || self.expected_helper_code_hash.trim().is_empty()
            || self.allowed_venues.is_empty()
            || self.max_quote_age_secs == 0
            || self.max_exposure_age_secs == 0
            || self.max_config_age_secs == 0
            || self.max_price_impact_bps > 10_000
            || self.exposure_safety_ceiling_bps != VENUE_EXPOSURE_SAFETY_CEILING_BPS
            || self.max_exposure_bps > self.exposure_safety_ceiling_bps
        {
            return Err(VenuePolicyRejection::InvalidPolicyConfig);
        }

        for venue in &self.allowed_venues {
            venue.validate_in(self.supported_network, profile)?;
        }
        Ok(())
    }

    fn validate_allowlist(
        &self,
        request: &VenueSettlementRequest,
    ) -> Result<(), VenuePolicyRejection> {
        let asset_pair_matches = self.allowed_venues.iter().any(|venue| {
            venue.asset_in == request.asset_in && venue.asset_out == request.asset_out
        });
        if !asset_pair_matches {
            return Err(VenuePolicyRejection::AssetNotAllowlisted);
        }

        let pool_matches = self.allowed_venues.iter().any(|venue| {
            venue.asset_in == request.asset_in
                && venue.asset_out == request.asset_out
                && venue.pool == request.pool
        });
        if !pool_matches {
            return Err(VenuePolicyRejection::PoolNotAllowlisted);
        }

        let exact_match = self.allowed_venues.iter().any(|venue| {
            venue.asset_in == request.asset_in
                && venue.asset_out == request.asset_out
                && venue.pool == request.pool
                && venue.helper == request.helper
        });
        if !exact_match {
            return Err(VenuePolicyRejection::HelperNotAllowlisted);
        }

        Ok(())
    }
}

fn validate_request_principals(
    request: &VenueSettlementRequest,
    profile: &VenueProfile,
) -> Result<(), VenuePolicyRejection> {
    if request.asset_in.principal.network != request.network
        || request.asset_out.principal.network != request.network
        || request.pool.principal.network != request.network
        || request.helper.principal.network != request.network
        || request.venue.network != request.network
    {
        return Err(VenuePolicyRejection::NetworkMismatch);
    }

    request.asset_in.validate_in(profile)?;
    request.asset_out.validate_in(profile)?;
    request.pool.validate_in(profile)?;
    request.helper.validate_in(profile)?;
    request.venue.asset_in.validate_in(profile)?;
    request.venue.asset_out.validate_in(profile)?;
    request.venue.pool.validate_in(profile)?;
    request.venue.helper.validate_in(profile)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenuePolicyDecision {
    AllowUnsigned,
    AllowShadow,
    Reject(VenuePolicyRejection),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenueIntentStatus {
    Rejected,
    ShadowOnly,
    UnsignedPrepared,
    Signed,
    Broadcast,
    Settled,
    Completed,
}

impl VenueIntentStatus {
    pub const fn is_settled_or_completed(self) -> bool {
        matches!(self, Self::Settled | Self::Completed)
    }
}

/// Unsigned venue intent produced after policy checks. This type does not
/// contain a signature, broadcast response, receipt, or reconciliation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenueUnsignedSettlementIntent {
    pub intent_version: String,
    pub policy_id: String,
    pub policy_revision: String,
    pub network: VenueNetwork,
    pub asset_in: VenueAssetRef,
    pub asset_out: VenueAssetRef,
    pub pool: VenuePoolRef,
    pub helper: VenueHelperRef,
    pub amount_in: u128,
    pub min_dy: u128,
    pub quote: VenueQuoteSnapshot,
    pub venue: VenueSnapshot,
    pub requested_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
    pub exposure: VenueExposureSnapshot,
    pub decision: VenuePolicyDecision,
    pub status: VenueIntentStatus,
    /// SHA-256 over the versioned canonical fields below. This is a dedupe key
    /// for future persistence/reconciliation, not replay prevention by itself.
    pub intent_hash: String,
}

impl VenueUnsignedSettlementIntent {
    pub fn compute_intent_hash_in(&self, profile: &VenueProfile) -> String {
        let mut hasher = Sha256::new();
        hasher.update(profile.intent_hash_domain);
        hasher.update(self.canonical_fields());
        hex::encode(hasher.finalize())
    }

    pub fn dedupe_key_in(&self, profile: &VenueProfile) -> String {
        format!("{}:{}", profile.intent_dedupe_prefix, self.intent_hash)
    }

    fn canonical_fields(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        put_str(&mut bytes, &self.intent_version);
        put_str(&mut bytes, &self.policy_id);
        put_str(&mut bytes, &self.policy_revision);
        put_str(&mut bytes, self.network.as_str());
        put_principal(&mut bytes, &self.asset_in.principal);
        put_principal(&mut bytes, &self.asset_out.principal);
        put_principal(&mut bytes, &self.pool.principal);
        put_principal(&mut bytes, &self.helper.principal);
        put_u128(&mut bytes, self.amount_in);
        put_u128(&mut bytes, self.min_dy);
        put_u128(&mut bytes, self.quote.amount_in);
        put_u128(&mut bytes, self.quote.amount_out);
        put_u64(&mut bytes, self.quote.quoted_at_epoch_secs);
        put_u64(&mut bytes, self.quote.expires_at_epoch_secs);
        put_u32(&mut bytes, self.quote.price_impact_bps);
        put_source(&mut bytes, &self.quote.source);
        put_str(&mut bytes, self.venue.network.as_str());
        put_principal(&mut bytes, &self.venue.asset_in.principal);
        put_principal(&mut bytes, &self.venue.asset_out.principal);
        put_principal(&mut bytes, &self.venue.pool.principal);
        put_principal(&mut bytes, &self.venue.helper.principal);
        put_str(&mut bytes, &self.venue.config_revision);
        put_str(&mut bytes, &self.venue.helper_code_hash);
        put_u8(
            &mut bytes,
            match self.venue.admin_state {
                VenueAdminState::KnownActive => 0,
                VenueAdminState::Paused => 1,
                VenueAdminState::Unknown => 2,
            },
        );
        put_source(&mut bytes, &self.venue.source);
        put_u64(&mut bytes, self.requested_at_epoch_secs);
        put_u64(&mut bytes, self.expires_at_epoch_secs);
        put_u128(&mut bytes, self.exposure.before);
        put_u128(&mut bytes, self.exposure.after);
        put_u128(&mut bytes, self.exposure.cap);
        put_source(&mut bytes, &self.exposure.source);
        put_u8(
            &mut bytes,
            match self.decision {
                VenuePolicyDecision::AllowUnsigned => 0,
                VenuePolicyDecision::AllowShadow => 1,
                VenuePolicyDecision::Reject(_) => 2,
            },
        );
        bytes
    }
}

fn put_principal(bytes: &mut Vec<u8>, principal: &VenuePrincipal) {
    put_str(bytes, principal.network.as_str());
    put_str(bytes, &principal.value);
}

fn put_source(bytes: &mut Vec<u8>, source: &VenueSourceSnapshot) {
    put_str(bytes, source.classification.as_str());
    put_u64(bytes, source.observed_at_epoch_secs);
}

fn put_str(bytes: &mut Vec<u8>, value: &str) {
    put_u64(bytes, value.len() as u64);
    bytes.extend_from_slice(value.as_bytes());
}

fn put_u8(bytes: &mut Vec<u8>, value: u8) {
    bytes.push(value);
}

fn put_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn put_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn put_u128(bytes: &mut Vec<u8>, value: u128) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VenuePolicyRejection {
    #[error("venue policy rejected: unsupported network")]
    UnsupportedNetwork,
    #[error("venue policy rejected: network-qualified identifier mismatch")]
    NetworkMismatch,
    #[error("venue policy rejected: malformed exact principal")]
    MalformedPrincipal,
    #[error("venue policy rejected: asset pair is not allowlisted")]
    AssetNotAllowlisted,
    #[error("venue policy rejected: pool is not allowlisted")]
    PoolNotAllowlisted,
    #[error("venue policy rejected: helper is not allowlisted")]
    HelperNotAllowlisted,
    #[error("venue policy rejected: venue snapshot does not match request identifiers")]
    VenueSnapshotMismatch,
    #[error("venue policy rejected: amount-in must be nonzero")]
    InvalidAmount,
    #[error("venue policy rejected: min-dy is required")]
    MissingMinimumOutput,
    #[error("venue policy rejected: min-dy must be nonzero")]
    ZeroMinimumOutput,
    #[error("venue policy rejected: quote amount does not match amount-in")]
    QuoteAmountMismatch,
    #[error("venue policy rejected: quote timestamp is from the future")]
    QuoteFromFuture,
    #[error("venue policy rejected: request timestamp is from the future")]
    RequestFromFuture,
    #[error("venue policy rejected: quote evidence timestamps are out of order")]
    InvalidQuoteTimestampOrder,
    #[error("venue policy rejected: exposure evidence timestamps are out of order")]
    InvalidExposureTimestampOrder,
    #[error("venue policy rejected: venue evidence timestamps are out of order")]
    InvalidVenueTimestampOrder,
    #[error("venue policy rejected: quote is expired")]
    QuoteExpired,
    #[error("venue policy rejected: quote is stale")]
    QuoteStale,
    #[error("venue policy rejected: exposure evidence is stale")]
    ExposureStale,
    #[error("venue policy rejected: venue evidence is stale")]
    VenueEvidenceStale,
    #[error("venue policy rejected: min-dy exceeds quoted output")]
    MinimumOutputExceedsQuote,
    #[error("venue policy rejected: policy revision is stale")]
    StalePolicyRevision,
    #[error("venue policy rejected: venue configuration revision is stale")]
    StaleConfigRevision,
    #[error("venue policy rejected: helper code hash does not match policy")]
    WrongCodeHash,
    #[error("venue policy rejected: venue is paused")]
    Paused,
    #[error("venue policy rejected: venue admin state is unknown")]
    UnknownAdminState,
    #[error("venue policy rejected: price impact exceeds policy")]
    PriceImpactExceeded,
    #[error("venue policy rejected: exposure cap is invalid")]
    InvalidExposureCap,
    #[error("venue policy rejected: exposure exceeds policy cap")]
    ExposureCapExceeded,
    #[error("venue policy rejected: policy configuration is invalid")]
    InvalidPolicyConfig,
}

#[cfg(test)]
mod neutrality_tests {
    use super::*;

    /// A profile that exists only in this test. If a second venue can be
    /// described without editing this module, the abstraction is real.
    const EXAMPLE_PROFILE: VenueProfile = VenueProfile {
        id: "example",
        manifest_version: "example-venue-manifest-v1",
        intent_version: "example-unsigned-intent-v1",
        intent_hash_domain: b"conxian:example:unsigned-intent:v1\0",
        intent_dedupe_prefix: "example-intent-v1",
        mainnet_principal_prefix: "EX",
        testnet_principal_prefix: "XE",
    };

    fn manifest_with_version(version: &str) -> VenueManifest {
        let principal = VenuePrincipal::new_in(
            VenueNetwork::Mainnet,
            "EX000000000000000000002Q6VF78.sbtc",
            &EXAMPLE_PROFILE,
        )
        .unwrap();
        let helper = VenueHelperRef {
            principal: VenuePrincipal::new_in(
                VenueNetwork::Mainnet,
                "EX000000000000000000002Q6VF78.example-helper",
                &EXAMPLE_PROFILE,
            )
            .unwrap(),
        };
        let pair = VenueAllowlistEntry {
            asset_in: VenueAssetRef::new(principal.clone()),
            asset_out: VenueAssetRef::new(principal.clone()),
            pool: VenuePoolRef::new(principal.clone()),
            helper: helper.clone(),
        };
        let source = VenueSourceSnapshot {
            classification: VenueSourceClass::Observed,
            observed_at_epoch_secs: 1_000,
        };
        let venue = VenueSnapshot {
            network: VenueNetwork::Mainnet,
            asset_in: pair.asset_in.clone(),
            asset_out: pair.asset_out.clone(),
            pool: pair.pool.clone(),
            helper,
            config_revision: "cfg-1".to_string(),
            helper_code_hash: "hash-1".to_string(),
            admin_state: VenueAdminState::KnownActive,
            source: source.clone(),
        };
        VenueManifest {
            manifest_version: version.to_string(),
            manifest_id: "example-manifest".to_string(),
            manifest_revision: "rev-1".to_string(),
            valid_from_epoch_secs: 900,
            expires_at_epoch_secs: 2_000,
            venue,
            policy: VenuePolicy {
                policy_id: "example-policy".to_string(),
                policy_revision: "rev-1".to_string(),
                supported_network: VenueNetwork::Mainnet,
                allowed_venues: vec![pair],
                expected_config_revision: "cfg-1".to_string(),
                expected_helper_code_hash: "hash-1".to_string(),
                max_quote_age_secs: 60,
                max_exposure_age_secs: 60,
                max_config_age_secs: 60,
                max_price_impact_bps: 100,
                max_exposure_bps: 1_000,
                exposure_safety_ceiling_bps: VENUE_EXPOSURE_SAFETY_CEILING_BPS,
            },
        }
    }

    #[test]
    fn second_venue_profile_is_described_without_touching_this_module() {
        let manifest = manifest_with_version(EXAMPLE_PROFILE.manifest_version);
        manifest.verify_at_in(1_010, &EXAMPLE_PROFILE).unwrap();
    }

    #[test]
    fn profile_manifest_version_is_enforced() {
        let manifest = manifest_with_version("alex-venue-manifest-v1");
        assert_eq!(
            manifest.verify_at_in(1_010, &EXAMPLE_PROFILE),
            Err(VenueManifestRejection::UnsupportedVersion)
        );
    }

    #[test]
    fn profile_principal_prefix_is_enforced() {
        let error = VenuePrincipal::new_in(
            VenueNetwork::Mainnet,
            "SP000000000000000000002Q6VF78.sbtc",
            &EXAMPLE_PROFILE,
        )
        .unwrap_err();
        assert_eq!(error, VenuePolicyRejection::MalformedPrincipal);
    }
}
