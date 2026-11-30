//! Bitflow venue adapter.
//!
//! Bitflow is the second venue admitted to the registry (owner decision,
//! 2026-11-30) and the first to be built on the neutral contract rather than
//! beside it: the profile lives in `conxian_core::bitflow_settlement`, the
//! sequence lives in [`crate::stacks::venue`], and this file is only the wire.
//!
//! **No endpoint is claimed verified here.** On 2026-11-30 the only Bitflow
//! surface that answered was `https://api.bitflowapis.finance/health` (HTTP 200);
//! every candidate quote path returned 404 and the docs host did not resolve from
//! the review environment. The quote path is therefore operator configuration,
//! and until it is supplied the client refuses instead of guessing.

use crate::stacks::venue::{
    VenueQuoteClient, VenueQuoteEvidence, VenueQuoteStatus, VenueSwapRequest,
};
use async_trait::async_trait;
use conxian_core::bitflow_settlement::{VerifiedBitflowVenueManifest, BITFLOW_VENUE_PROFILE};
use conxian_core::venue::VenueSourceClass;
use conxian_core::{ConxianError, ConxianResult};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Bitflow's public API host. Reachability only — not a quote contract.
pub const BITFLOW_API_HOST: &str = "https://api.bitflowapis.finance";

/// The one path observed answering on 2026-11-30 (HTTP 200).
pub const BITFLOW_HEALTH_PATH: &str = "/health";

/// A Bitflow quote endpoint that an operator has verified and chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitflowQuoteEndpoint {
    pub base_url: String,
    pub quote_path: String,
}

impl BitflowQuoteEndpoint {
    pub fn new(base_url: impl Into<String>, quote_path: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            quote_path: quote_path.into(),
        }
    }
}

pub struct BitflowClient {
    endpoint: Option<BitflowQuoteEndpoint>,
    http: reqwest::Client,
}

impl BitflowClient {
    /// A client with no configured endpoint. Every quote attempt fails closed.
    pub fn disabled() -> Self {
        Self {
            endpoint: None,
            http: reqwest::Client::new(),
        }
    }

    pub fn with_endpoint(endpoint: BitflowQuoteEndpoint) -> Self {
        Self {
            endpoint: Some(endpoint),
            http: reqwest::Client::new(),
        }
    }
}

/// Tolerant shape for an operator-verified quote response. Field aliases keep
/// the adapter usable across the naming variants venues use, without making the
/// response look more trustworthy than it is: the evidence is always marked
/// `UnverifiedEndpoint` until an observing client replaces this one.
#[derive(Debug, Deserialize)]
struct RawQuote {
    #[serde(alias = "amount_out", alias = "amountOut", alias = "amount")]
    amount_out: Option<f64>,
}

#[async_trait]
impl VenueQuoteClient for BitflowClient {
    fn venue_id(&self) -> &'static str {
        BITFLOW_VENUE_PROFILE.id
    }

    async fn quote(&self, request: &VenueSwapRequest) -> ConxianResult<VenueQuoteEvidence> {
        let endpoint = self
            .endpoint
            .as_ref()
            .ok_or_else(|| ConxianError::VerifierUnavailable)?;
        let url = format!("{}{}", endpoint.base_url, endpoint.quote_path);
        let response = self
            .http
            .get(&url)
            .query(&[
                ("tokenX", request.token_x.as_str()),
                ("tokenY", request.token_y.as_str()),
                ("amountX", &request.amount.to_string()),
            ])
            .send()
            .await
            .map_err(|error| ConxianError::Api(error.to_string()))?;
        let observed_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let status = response.status();
        let body: RawQuote = response
            .json()
            .await
            .map_err(|error| ConxianError::Api(error.to_string()))?;
        let amount_out = body
            .amount_out
            .filter(|value| *value > 0.0)
            .ok_or_else(|| {
                ConxianError::Api(format!(
                    "bitflow quote returned no usable amount (HTTP {status})"
                ))
            })?;
        Ok(VenueQuoteEvidence {
            amount_out: amount_out as u128,
            // A REST response is not observed venue evidence: there is no code
            // hash, no config revision, no exposure snapshot. Marking it Observed
            // would let unverifiable data reach policy.
            source: VenueSourceClass::Unverified,
            status: VenueQuoteStatus::UnverifiedEndpoint,
            endpoint: url,
            quoted_at_epoch_secs: None,
            expires_at_epoch_secs: None,
            observed_at_epoch_secs: Some(observed_at),
            price_impact_bps: None,
            exposure: None,
        })
    }
}

/// Build the fail-closed Bitflow preparer. Without an operator-supplied manifest
/// it can only refuse, which is the state the gateway ships in.
pub fn bitflow_preparer(
    client: Arc<BitflowClient>,
    manifest: Option<VerifiedBitflowVenueManifest>,
) -> crate::stacks::venue::VenuePreparationService {
    let dyn_client: Arc<dyn VenueQuoteClient> = client;
    crate::stacks::venue::VenuePreparationService::new(&BITFLOW_VENUE_PROFILE, dyn_client, manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacks::venue::{VenuePreparationService, VenuePrepareError};

    fn service() -> VenuePreparationService {
        let client: Arc<dyn VenueQuoteClient> = Arc::new(BitflowClient::disabled());
        VenuePreparationService::disabled(&BITFLOW_VENUE_PROFILE, client)
    }

    fn request() -> VenueSwapRequest {
        VenueSwapRequest {
            token_x: "SP000000000000000000002Q6VF78.token-sbtc".to_string(),
            token_y: "SP000000000000000000002Q6VF78.token-stx".to_string(),
            amount: 1_000_000,
            min_dy: Some(1),
        }
    }

    #[tokio::test]
    async fn disabled_bitflow_refuses_quote_requests() {
        let client = BitflowClient::disabled();
        let error = client.quote(&request()).await.unwrap_err();
        assert!(matches!(error, ConxianError::VerifierUnavailable));
    }

    #[tokio::test]
    async fn without_a_manifest_bitflow_cannot_prepare() {
        let error = service().prepare(request(), 1_010).await.unwrap_err();
        assert_eq!(
            error,
            VenuePrepareError::ManifestUnavailable(BITFLOW_VENUE_PROFILE.id)
        );
    }

    #[tokio::test]
    async fn bitflow_rejects_zero_minimum_output_before_any_evidence() {
        let mut request = request();
        request.min_dy = Some(0);
        let error = service().prepare(request, 1_010).await.unwrap_err();
        assert_eq!(
            error,
            VenuePrepareError::InvalidMinimumOutput(BITFLOW_VENUE_PROFILE.id)
        );
    }
}
