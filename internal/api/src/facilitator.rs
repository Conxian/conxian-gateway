//! x402 v2 facilitator surface: `supported`, `verify`, `settle`.
//!
//! Conxian acts as a **non-custodial** facilitator. It never holds funds and
//! never moves them: it verifies a payment proof the client already holds and,
//! on settlement, records the committed payment hash so a replay cannot settle
//! twice. That is exactly the trust-layer role in ADR-002, and it is why the
//! protocol fee is a trust-layer fee rather than a protocol cut.
//!
//! The only scheme implemented today is `l402` on `lightning`, backed by
//! [`crate::l402::verify_l402`] — macaroon HMAC, preimage/SHA-256 match, and the
//! `resource`/`expiry` caveats. EVM `exact` is deliberately absent: the gateway
//! has no EVM settlement rail, and advertising one would be a false capability.

use axum::{http::StatusCode, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::l402::{root_key, verify_l402};

/// x402 protocol version this surface speaks.
pub const X402_VERSION: u32 = 2;
/// The only payment scheme the gateway can verify and settle.
pub const SCHEME: &str = "l402";
/// The only network the gateway can verify and settle on.
pub const NETWORK: &str = "lightning";
/// How long a settled payment hash stays claimed, so a replay is refused.
pub const REPLAY_TTL_SECONDS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedKind {
    pub x402_version: u32,
    pub scheme: String,
    pub network: String,
    pub extra: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentPayload {
    pub scheme: String,
    pub network: String,
    pub payload: L402Payload,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct L402Payload {
    /// Base64 macaroon from the `WWW-Authenticate: L402` challenge.
    pub macaroon: String,
    /// Hex-encoded payment preimage.
    pub preimage: String,
    /// The resource the macaroon was minted for.
    pub resource: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRequirements {
    pub scheme: String,
    pub network: String,
    pub resource: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRequest {
    #[serde(default, rename = "x402Version")]
    pub x402_version: Option<u32>,
    pub payment_payload: PaymentPayload,
    pub payment_requirements: PaymentRequirements,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResponse {
    pub is_valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_reason: Option<String>,
    /// The committed payment hash. L402 has no payer identity to disclose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payer: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleResponse {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Validate a payment against the requirements, without side effects.
///
/// Returns the committed payment hash on success. Every failure names a reason
/// the caller can log; none of them fall through to "valid".
pub fn verify_payment(req: &PaymentRequest, now: u64) -> Result<String, String> {
    if let Some(version) = req.x402_version {
        if version != X402_VERSION {
            return Err("unsupported_x402_version".into());
        }
    }
    let payload = &req.payment_payload;
    let requirements = &req.payment_requirements;

    if payload.scheme != SCHEME || requirements.scheme != SCHEME {
        return Err("unsupported_scheme".into());
    }
    if payload.network != NETWORK || requirements.network != NETWORK {
        return Err("unsupported_network".into());
    }
    if payload.payload.resource != requirements.resource {
        return Err("resource_mismatch".into());
    }

    let hash = verify_l402(
        root_key(),
        &payload.payload.macaroon,
        &payload.payload.preimage,
        &requirements.resource,
        now,
    )
    .map_err(|error| reason_for(&error))?;

    // The preimage must be the 32-byte hash preimage, not an arbitrary blob:
    // `verify_l402` already compares digests, this rejects short inputs early.
    let preimage = hex::decode(payload.payload.preimage.trim()).map_err(|_| "invalid_preimage")?;
    if preimage.len() != 32 {
        return Err("invalid_preimage".into());
    }

    Ok(hash)
}

fn reason_for(error: &crate::l402::L402Error) -> String {
    use crate::l402::L402Error;
    match error {
        L402Error::Expired { .. } => "expired",
        L402Error::PreimageMismatch => "preimage_mismatch",
        L402Error::CaveatMismatch(_) => "caveat_mismatch",
        L402Error::MissingCaveat(_) => "missing_caveat",
        L402Error::InvalidSignature => "invalid_signature",
        _ => "invalid_payment",
    }
    .to_string()
}

fn replay_guard() -> &'static Mutex<HashMap<String, u64>> {
    static REPLAY: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    REPLAY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Claim a payment hash exactly once. Returns `false` when it was already
/// claimed and the TTL has not lapsed.
fn claim(payment_hash: &str, now: u64) -> bool {
    let mut guard = match replay_guard().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.retain(|_, claimed_at| now.saturating_sub(*claimed_at) < REPLAY_TTL_SECONDS);
    if guard.contains_key(payment_hash) {
        return false;
    }
    guard.insert(payment_hash.to_string(), now);
    true
}

/// Settle a verified payment. Non-custodial: the "transaction" is the committed
/// payment hash, not an on-chain transfer.
pub fn settle_payment(req: &PaymentRequest, now: u64) -> SettleResponse {
    match verify_payment(req, now) {
        Err(reason) => SettleResponse {
            success: false,
            transaction: None,
            network: Some(NETWORK.to_string()),
            payer: None,
            error_reason: Some(reason),
        },
        Ok(hash) => {
            if !claim(&hash, now) {
                return SettleResponse {
                    success: false,
                    transaction: None,
                    network: Some(NETWORK.to_string()),
                    payer: Some(hash),
                    error_reason: Some("duplicate_settlement".into()),
                };
            }
            SettleResponse {
                success: true,
                transaction: Some(hash.clone()),
                network: Some(NETWORK.to_string()),
                payer: Some(hash),
                error_reason: None,
            }
        }
    }
}

pub async fn supported_handler() -> Json<Value> {
    Json(json!({
        "x402Version": X402_VERSION,
        "kinds": [SupportedKind {
            x402_version: X402_VERSION,
            scheme: SCHEME.to_string(),
            network: NETWORK.to_string(),
            extra: json!({
                "asset": "lightning",
                "nonCustodial": true,
                "description": "L402 macaroon + preimage. Conxian verifies and records; it never holds funds.",
            }),
        }],
    }))
}

pub async fn verify_handler(Json(req): Json<PaymentRequest>) -> impl IntoResponse {
    match verify_payment(&req, now_seconds()) {
        Ok(payer) => (
            StatusCode::OK,
            Json(VerifyResponse {
                is_valid: true,
                invalid_reason: None,
                payer: Some(payer),
            }),
        ),
        Err(reason) => (
            StatusCode::OK,
            Json(VerifyResponse {
                is_valid: false,
                invalid_reason: Some(reason),
                payer: None,
            }),
        ),
    }
}

pub async fn settle_handler(Json(req): Json<PaymentRequest>) -> impl IntoResponse {
    let response = settle_payment(&req, now_seconds());
    let status = if response.success {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    (status, Json(response))
}

/// `sha256(preimage)` as hex, used by callers that mint their own invoices.
pub fn payment_hash_for(preimage: &[u8]) -> String {
    hex::encode(Sha256::digest(preimage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l402::mint_for_invoice;

    const RESOURCE: &str = "https://api.conxian.dev/api/v1/agent/job";

    fn request(preimage: &[u8], resource: &str, expiry: u64) -> PaymentRequest {
        let hash = payment_hash_for(preimage);
        let macaroon = mint_for_invoice(&hash, resource, expiry).expect("mint macaroon");
        PaymentRequest {
            x402_version: Some(X402_VERSION),
            payment_payload: PaymentPayload {
                scheme: SCHEME.into(),
                network: NETWORK.into(),
                payload: L402Payload {
                    macaroon,
                    preimage: hex::encode(preimage),
                    resource: resource.into(),
                },
            },
            payment_requirements: PaymentRequirements {
                scheme: SCHEME.into(),
                network: NETWORK.into(),
                resource: resource.into(),
            },
        }
    }

    #[test]
    fn verifies_a_valid_l402_payment() {
        let now = 1_800_000_000;
        let req = request(&[7u8; 32], RESOURCE, now + 600);
        let hash = verify_payment(&req, now).expect("valid");
        assert_eq!(hash, payment_hash_for(&[7u8; 32]));
    }

    #[test]
    fn rejects_an_expired_payment() {
        let now = 1_800_000_000;
        let req = request(&[9u8; 32], RESOURCE, now - 1);
        assert_eq!(verify_payment(&req, now).unwrap_err(), "expired");
    }

    #[test]
    fn rejects_a_wrong_preimage() {
        let now = 1_800_000_000;
        let mut req = request(&[3u8; 32], RESOURCE, now + 600);
        req.payment_payload.payload.preimage = hex::encode([4u8; 32]);
        assert_eq!(verify_payment(&req, now).unwrap_err(), "preimage_mismatch");
    }

    #[test]
    fn rejects_a_resource_mismatch() {
        let now = 1_800_000_000;
        let mut req = request(&[5u8; 32], RESOURCE, now + 600);
        req.payment_requirements.resource = "https://api.conxian.dev/other".into();
        assert_eq!(verify_payment(&req, now).unwrap_err(), "resource_mismatch");
    }

    #[test]
    fn rejects_an_unsupported_scheme_rather_than_guessing() {
        let now = 1_800_000_000;
        let mut req = request(&[6u8; 32], RESOURCE, now + 600);
        req.payment_payload.scheme = "exact".into();
        assert_eq!(verify_payment(&req, now).unwrap_err(), "unsupported_scheme");
    }

    #[test]
    fn rejects_an_unsupported_network() {
        let now = 1_800_000_000;
        let mut req = request(&[8u8; 32], RESOURCE, now + 600);
        req.payment_requirements.network = "base-sepolia".into();
        assert_eq!(
            verify_payment(&req, now).unwrap_err(),
            "unsupported_network"
        );
    }

    #[test]
    fn settles_once_and_refuses_the_replay() {
        let now = 1_800_000_000;
        let req = request(&[11u8; 32], RESOURCE, now + 600);

        let first = settle_payment(&req, now);
        assert!(first.success, "{first:?}");
        assert_eq!(first.network.as_deref(), Some(NETWORK));

        let second = settle_payment(&req, now);
        assert!(!second.success);
        assert_eq!(second.error_reason.as_deref(), Some("duplicate_settlement"));
    }

    #[test]
    fn does_not_settle_an_invalid_payment() {
        let now = 1_800_000_000;
        let req = request(&[12u8; 32], RESOURCE, now - 5);
        let settled = settle_payment(&req, now);
        assert!(!settled.success);
        assert_eq!(settled.error_reason.as_deref(), Some("expired"));
        assert!(settled.transaction.is_none());
    }
}
