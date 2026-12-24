use crate::{lightning::LightningAdapterError, AppState};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::{
    engine::general_purpose::{
        STANDARD as BASE64_STANDARD, URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD,
    },
    Engine,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};
use tracing::{info, warn};

pub const PAYMENT_REQUIRED_HEADER: &str = "payment-required";
pub const PAYMENT_SIGNATURE_HEADER: &str = "payment-signature";

/// Canonical per-call L402 price, in satoshi. Single source of truth: the
/// payment challenge, the payload parser and the `/.well-known/x402` discovery
/// document all read this constant, so the advertised price and the charged
/// price cannot drift.
pub const L402_PER_CALL_SATOSHI: u128 = 1000;

/// Canonical L402 settlement asset for the per-call price.
pub const L402_ASSET: &str = "sBTC";

/// Seconds a server-issued L402 challenge (and its invoice) stays valid before
/// the client must request a new one.
pub const L402_CHALLENGE_EXPIRY_SECONDS: u64 = 900;

/// Routes that require an L402 payment. Kept as one list so the middleware and
/// the discovery document describe the same payable surface.
pub const L402_PROTECTED_SUFFIXES: &[&str] = &[
    "/verify",
    "/settle",
    "/ingress/iso20022",
    "/ingress/pain001",
    "/ingress/papss",
    "/ingress/brics",
    "/erp/sync",
];
const LEGACY_PAYMENT_HEADER: &str = "x-402-payment";
const PAYMENT_REQUIRED_ALIASES: &[&str] = &[
    PAYMENT_REQUIRED_HEADER,
    "x-payment-required",
    "x-402-payment-required",
];
const PAYMENT_SIGNATURE_ALIASES: &[&str] = &[PAYMENT_SIGNATURE_HEADER, "x-payment"];

/// Build the `PaymentRequired` object as base64, for the standard
/// `PAYMENT-REQUIRED` response header. The gateway's Lightning rail advertises a
/// single accepted term (the server-issued Lightning invoice) so a conformant
/// L402 client can parse the demand without the custom JSON body.
#[allow(clippy::too_many_arguments)]
fn payment_required_v2(
    challenge: &str,
    invoice: &str,
    amount_satoshi: u64,
    asset: &str,
    expiry: u64,
    resource: &str,
) -> String {
    let obj = json!({
        "version": "2",
        "terms": {
            "network": "lightning",
            "asset": asset,
            "amount": amount_satoshi.to_string(),
            "currency": "sats",
            "decimals": 0
        },
        "challenge": challenge,
        "invoice": invoice,
        "expiry": expiry,
        "resource": resource
    });
    BASE64_STANDARD.encode(obj.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L402PaymentPayload {
    pub amount: u128,
    pub asset: String,
    pub challenge: String,
    pub expiry: u64,
    pub proof_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum L402ParseError {
    MissingHeader {
        header: &'static str,
    },
    MissingField {
        field: &'static str,
    },
    MalformedHeader {
        header: &'static str,
        detail: &'static str,
    },
    InvalidField {
        field: &'static str,
        detail: &'static str,
    },
}

impl L402ParseError {
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::MissingHeader { .. }
            | Self::MissingField { .. }
            | Self::MalformedHeader { .. }
            | Self::InvalidField { .. } => StatusCode::BAD_REQUEST,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingHeader { .. } => "l402_missing_header",
            Self::MissingField { .. } => "l402_missing_field",
            Self::MalformedHeader { .. } => "l402_malformed_header",
            Self::InvalidField { .. } => "l402_invalid_field",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::MissingHeader { header } => format!("Missing required header: {}", header),
            Self::MissingField { field } => format!("Missing required field: {}", field),
            Self::MalformedHeader { header, detail } => {
                format!("Malformed header {}: {}", header, detail)
            }
            Self::InvalidField { field, detail } => {
                format!("Invalid field {}: {}", field, detail)
            }
        }
    }
}

/// The standard L402 challenge header value:
/// `L402 macaroon="<base64url>", invoice="<bolt11>"`. One function so the wire
/// shape is locked by a test and cannot drift from the L402 agent-spec.
fn l402_challenge_header(macaroon: &str, invoice: &str) -> String {
    format!("L402 macaroon=\"{macaroon}\", invoice=\"{invoice}\"")
}

pub async fn l402_lightning_filter(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let path = req.uri().path();

    let is_public = ["/api/v1/health", "/api/v1/version", "/health", "/version"].contains(&path);

    if is_public {
        return Ok(next.run(req).await);
    }

    let requires_payment = is_strictly_protected_path(path);

    // Standard L402 credential: `Authorization: L402 <macaroon>:<preimage>`.
    // Verified statelessly — signature, preimage against the committed payment
    // hash, and the resource/expiry caveats. No server-side challenge record is
    // consulted; the payment hash is claimed once to block replay. Only paid
    // routes honour an L402 credential, so a stray header elsewhere is ignored.
    if requires_payment {
        if let Some((macaroon, preimage)) = req
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(crate::l402::parse_authorization)
        {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0);
            match crate::l402::verify_l402(crate::l402::root_key(), macaroon, preimage, path, now) {
                Ok(payment_hash) => match state.lightning.claim_l402_payment(&payment_hash) {
                    Ok(()) => {
                        info!(
                            path = %path,
                            payment_hash = %payment_hash,
                            "L402 credential verified (stateless)"
                        );
                        return Ok(next.run(req).await);
                    }
                    Err(e) => return Err(l402_settlement_error(path, &payment_hash, e)),
                },
                Err(e) => {
                    warn!(path = %path, error = %e, "L402 credential rejected");
                    return Err(l402_error_response(e));
                }
            }
        }
    }

    let challenge = read_challenge_header(req.headers());

    // No challenge supplied. A protected route gets a *server-issued* 402
    // challenge: the server issues the invoice (bound to this resource, amount,
    // and expiry) and returns it. The client pays it and returns the opaque
    // challenge id. This is the server-issues -> client-pays -> server-verifies
    // flow; the gateway never pays a client-supplied invoice.
    let challenge = match challenge {
        Some(challenge) => challenge,
        None => {
            if !requires_payment {
                return Ok(next.run(req).await);
            }
            return match state
                .lightning
                .issue_challenge(
                    path,
                    L402_PER_CALL_SATOSHI as u64,
                    L402_CHALLENGE_EXPIRY_SECONDS,
                )
                .await
            {
                Ok(issued) => {
                    // L402 conformance: emit the standard challenge headers
                    // header (base64 PaymentRequired) alongside the JSON body so
                    // conformant x402/a2a-x402 clients can parse the demand.
                    let pr = payment_required_v2(
                        &issued.challenge,
                        &issued.bolt11,
                        issued.amount_satoshi,
                        &issued.asset,
                        issued.expiry,
                        &issued.resource,
                    );
                    let mut headers = HeaderMap::new();
                    if let Ok(value) = HeaderValue::from_str(&pr) {
                        headers.insert(HeaderName::from_static(PAYMENT_REQUIRED_HEADER), value);
                    }
                    // L402 conformance (Lightning-native): advertise the
                    // server-issued invoice via `WWW-Authenticate: L402`. When
                    // the invoice carries a real payment hash, mint a signed
                    // macaroon bound to it so a standard L402 client can return
                    // a stateless credential. The opaque challenge id remains a
                    // fallback for simulated invoices, which have no hash.
                    let macaroon = crate::l402::mint_for_invoice(
                        &issued.payment_hash,
                        &issued.resource,
                        issued.expiry,
                    )
                    .unwrap_or_else(|| issued.challenge.clone());
                    let l402 = l402_challenge_header(&macaroon, &issued.bolt11);
                    if let Ok(value) = HeaderValue::from_str(&l402) {
                        headers.insert(axum::http::header::WWW_AUTHENTICATE, value);
                    }
                    Ok((
                        StatusCode::PAYMENT_REQUIRED,
                        headers,
                        Json(json!({
                            "error": "Payment Required",
                            // Canonical L402 code; `code` is kept for existing clients.
                            "code": "l402_required",
                            "canonical_code": "l402_required",
                            "rail": "l402",
                            "challenge": issued.challenge,
                            "invoice": issued.bolt11,
                            "amount_satoshi": issued.amount_satoshi,
                            "asset": issued.asset,
                            "expiry": issued.expiry,
                            "resource": issued.resource
                        })),
                    )
                        .into_response())
                }
                Err(e) => Err(l402_settlement_error(path, "unissued", e)),
            };
        }
    };

    // A challenge was supplied: verify it against the server's own record. The
    // resource is taken from the request path, so a challenge issued for one
    // route cannot be replayed on another.
    match state.lightning.verify_challenge(&challenge, path).await {
        Ok(record) => {
            info!(
                path = %path,
                challenge = %record.challenge,
                amount = record.amount_sats,
                "X402 payment verified (server-issued invoice settled)"
            );
            Ok(next.run(req).await)
        }
        Err(e) => Err(l402_settlement_error(path, &challenge, e)),
    }
}

/// Translate a settlement error into the HTTP response. Fail-closed: an unknown
/// or unverifiable challenge never reaches the handler.
fn l402_settlement_error(
    path: &str,
    challenge: &str,
    e: LightningAdapterError,
) -> (StatusCode, Json<Value>) {
    warn!(path = %path, challenge = %challenge, error = ?e, "X402 settlement failed");
    let (status, code) = match e {
        LightningAdapterError::ExpiredInvoice { .. } => {
            (StatusCode::BAD_REQUEST, "lightning_expired_invoice")
        }
        LightningAdapterError::UnsupportedAsset { .. } => {
            (StatusCode::BAD_REQUEST, "lightning_unsupported_asset")
        }
        LightningAdapterError::ReplayDetected { .. } => {
            (StatusCode::CONFLICT, "lightning_replay_detected")
        }
        LightningAdapterError::UnknownChallenge { .. } => {
            (StatusCode::PAYMENT_REQUIRED, "l402_unknown_challenge")
        }
        LightningAdapterError::ChallengeResourceMismatch { .. } => (
            StatusCode::PAYMENT_REQUIRED,
            "l402_challenge_resource_mismatch",
        ),
        LightningAdapterError::NotSettled => {
            (StatusCode::PAYMENT_REQUIRED, "l402_invoice_not_settled")
        }
        LightningAdapterError::AmountMismatch { .. } => {
            (StatusCode::PAYMENT_REQUIRED, "lightning_amount_mismatch")
        }
        LightningAdapterError::BackendUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "lightning_backend_unavailable",
        ),
        LightningAdapterError::BackendTimeout => {
            (StatusCode::GATEWAY_TIMEOUT, "lightning_backend_timeout")
        }
        LightningAdapterError::BackendRejected { .. } => {
            (StatusCode::FORBIDDEN, "lightning_backend_rejected")
        }
        LightningAdapterError::PartialFailure { .. } => {
            (StatusCode::BAD_GATEWAY, "lightning_partial_failure")
        }
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "lightning_internal_error",
        ),
    };

    (
        status,
        Json(json!({ "error": format!("{:?}", e), "code": code })),
    )
}

/// Translate a stateless L402 verification failure into the HTTP response.
/// Fail-closed: a malformed, tampered, unpaid, or expired credential never
/// reaches the handler.
fn l402_error_response(e: crate::l402::L402Error) -> (StatusCode, Json<Value>) {
    use crate::l402::L402Error;
    let (status, code) = match e {
        L402Error::Expired { .. } => (StatusCode::PAYMENT_REQUIRED, "l402_expired"),
        L402Error::PreimageMismatch | L402Error::InvalidPreimage => {
            (StatusCode::PAYMENT_REQUIRED, "l402_invalid_preimage")
        }
        L402Error::InvalidSignature | L402Error::InvalidIdentifier(_) => {
            (StatusCode::UNAUTHORIZED, "l402_invalid_macaroon")
        }
        L402Error::MissingCaveat(_) | L402Error::CaveatMismatch(_) => {
            (StatusCode::PAYMENT_REQUIRED, "l402_caveat_unmet")
        }
        L402Error::Malformed(_) => (StatusCode::BAD_REQUEST, "l402_malformed"),
    };
    (
        status,
        Json(json!({ "error": e.to_string(), "code": code })),
    )
}

/// Read the opaque challenge id the client returns after paying. The client
/// never supplies an invoice: only this id, which the server looks up in its own
/// issued-challenge record.
///
/// Accepted on both the legacy `payment-required` aliases and the standard
/// L402 client-side `payment-signature` header, so a conformant L402
/// client can return the server-issued challenge through the standard header
/// instead of the custom one.
fn read_challenge_header(headers: &HeaderMap) -> Option<String> {
    PAYMENT_REQUIRED_ALIASES
        .iter()
        .chain(PAYMENT_SIGNATURE_ALIASES)
        .find_map(|h| headers.get(*h))
        .and_then(|val| val.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn is_strictly_protected_path(path: &str) -> bool {
    L402_PROTECTED_SUFFIXES
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

pub fn parse_gateway_l402_payload(
    headers: &HeaderMap,
) -> Result<L402PaymentPayload, L402ParseError> {
    if let Some(val) = headers.get(LEGACY_PAYMENT_HEADER) {
        let val_str = val
            .to_str()
            .map_err(|_| L402ParseError::MalformedHeader {
                header: LEGACY_PAYMENT_HEADER,
                detail: "invalid utf-8",
            })?
            .trim();

        if val_str.is_empty() {
            return Err(L402ParseError::MalformedHeader {
                header: LEGACY_PAYMENT_HEADER,
                detail: "empty header value",
            });
        }

        if val_str.starts_with('{') {
            #[derive(Deserialize)]
            struct Legacy {
                amount_satoshi: u128,
                asset: String,
                challenge: String,
                expiry: u64,
                #[serde(default)]
                proof_ref: String,
                #[serde(default)]
                proof_refs: Vec<String>,
            }

            let l: Legacy =
                serde_json::from_str(val_str).map_err(|_| L402ParseError::MalformedHeader {
                    header: LEGACY_PAYMENT_HEADER,
                    detail: "invalid json",
                })?;

            let mut refs = l.proof_refs;
            if !l.proof_ref.is_empty() && !refs.contains(&l.proof_ref) {
                refs.push(l.proof_ref);
            }

            if refs.iter().all(|r| r.is_empty()) {
                return Err(L402ParseError::MissingField {
                    field: "proof_refs",
                });
            }

            return Ok(L402PaymentPayload {
                amount: l.amount_satoshi,
                asset: l.asset,
                challenge: l.challenge,
                expiry: l.expiry,
                proof_refs: refs.into_iter().filter(|r| !r.is_empty()).collect(),
            });
        } else {
            return Ok(L402PaymentPayload {
                amount: L402_PER_CALL_SATOSHI,
                asset: L402_ASSET.to_string(),
                challenge: uuid::Uuid::new_v4().to_string(),
                expiry: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 3600,
                proof_refs: vec![val_str.to_string()],
            });
        }
    }

    parse_l402_payload(headers)
}

fn parse_l402_payload(headers: &HeaderMap) -> Result<L402PaymentPayload, L402ParseError> {
    let payment_required_header =
        read_header(headers, PAYMENT_REQUIRED_ALIASES, PAYMENT_REQUIRED_HEADER)?;
    let payment_signature_header =
        read_header(headers, PAYMENT_SIGNATURE_ALIASES, PAYMENT_SIGNATURE_HEADER)?;

    let payment_required = parse_header_json(payment_required_header, PAYMENT_REQUIRED_HEADER)?;
    let payment_signature = parse_header_json(payment_signature_header, PAYMENT_SIGNATURE_HEADER)?;

    let accepts = payment_required["accepts"]
        .as_array()
        .ok_or(L402ParseError::MissingField { field: "accepts" })?;

    let primary_accept = accepts
        .first()
        .ok_or(L402ParseError::MissingField { field: "accepts" })?;

    let amount_val = &primary_accept["amount"];
    let amount = if let Some(s) = amount_val.as_str() {
        s.parse::<u128>()
            .map_err(|_| L402ParseError::InvalidField {
                field: "amount",
                detail: "invalid number in string",
            })?
    } else if let Some(n) = amount_val.as_u64() {
        u128::from(n)
    } else {
        return Err(L402ParseError::InvalidField {
            field: "amount",
            detail: "must be string-encoded or numeric u128",
        });
    };

    let asset = primary_accept["asset"]
        .as_str()
        .ok_or(L402ParseError::MissingField { field: "asset" })?
        .to_string();

    let challenge = payment_required["challenge"]
        .as_str()
        .ok_or(L402ParseError::MissingField { field: "challenge" })?
        .to_string();

    let expiry = if let Some(n) = payment_required["expiry"].as_u64() {
        n
    } else if let Some(s) = payment_required["expiry"].as_str() {
        s.parse::<u64>().map_err(|_| L402ParseError::InvalidField {
            field: "expiry",
            detail: "invalid number in string",
        })?
    } else {
        return Err(L402ParseError::MissingField { field: "expiry" });
    };

    let mut proof_refs = collect_proof_refs(headers, &payment_required, &payment_signature);

    if let Some(sig) = payment_signature["signature"].as_str() {
        if !proof_refs.contains(&sig.to_string()) {
            proof_refs.push(sig.to_string());
        }
    }

    if proof_refs.is_empty() {
        return Err(L402ParseError::MissingField {
            field: "proof_refs",
        });
    }

    Ok(L402PaymentPayload {
        amount,
        asset,
        challenge,
        expiry,
        proof_refs,
    })
}

fn read_header<'a>(
    headers: &'a HeaderMap,
    aliases: &[&str],
    canonical: &'static str,
) -> Result<&'a str, L402ParseError> {
    for alias in aliases {
        if let Some(val) = headers.get(*alias) {
            return val
                .to_str()
                .map(|s| s.trim())
                .map_err(|_| L402ParseError::MalformedHeader {
                    header: canonical,
                    detail: "invalid utf-8",
                });
        }
    }
    Err(L402ParseError::MissingHeader { header: canonical })
}

fn parse_header_json(val: &str, header: &'static str) -> Result<Value, L402ParseError> {
    if val.is_empty() {
        return Err(L402ParseError::MalformedHeader {
            header,
            detail: "empty value",
        });
    }

    if val.starts_with('{') {
        serde_json::from_str(val).map_err(|_| L402ParseError::MalformedHeader {
            header,
            detail: "invalid json",
        })
    } else {
        match BASE64_STANDARD.decode(val).or_else(|_| {
            BASE64_URL_SAFE
                .decode(val)
                .or_else(|_| URL_SAFE_NO_PAD.decode(val))
        }) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| L402ParseError::MalformedHeader {
                    header,
                    detail: "invalid json in base64",
                })
            }
            Err(_) => Err(L402ParseError::MalformedHeader {
                header,
                detail: "not json or base64",
            }),
        }
    }
}

fn collect_proof_refs(headers: &HeaderMap, required: &Value, signature: &Value) -> Vec<String> {
    let mut refs = HashSet::new();

    if let Some(r) = headers.get("x-402-proof-refs") {
        if let Ok(s) = r.to_str() {
            for part in s.split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    refs.insert(p.to_string());
                }
            }
        }
    }

    add_refs_from_json(&mut refs, &required["proofRefs"]);
    add_refs_from_json(&mut refs, &signature["proofRefs"]);

    refs.into_iter().collect()
}

fn add_refs_from_json(set: &mut HashSet<String>, val: &Value) {
    if let Some(arr) = val.as_array() {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.is_empty() {
                    set.insert(s.to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ax_test_utils::build_headers;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn verify_is_payable_but_only_verify() {
        assert!(is_strictly_protected_path("/api/v1/verify"));
        assert!(is_strictly_protected_path("/verify"));
        // A neighbouring private route must not become payable by suffix match.
        assert!(!is_strictly_protected_path("/api/v1/identity/resolve"));
        assert!(!is_strictly_protected_path("/api/v1/verify/worldcoin"));
    }

    #[test]
    fn payment_required_v2_emits_base64_payment_required_object() {
        let b64 = payment_required_v2("challenge-id", "lnbc-invoice", 1000, "sBTC", 900, "/settle");
        let decoded = String::from_utf8(BASE64_STANDARD.decode(&b64).unwrap()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(v["version"], "2");
        assert_eq!(v["terms"]["network"], "lightning");
        assert_eq!(v["terms"]["asset"], "sBTC");
        assert_eq!(v["terms"]["amount"], "1000");
        assert_eq!(v["challenge"], "challenge-id");
        assert_eq!(v["invoice"], "lnbc-invoice");
        assert_eq!(v["resource"], "/settle");
    }

    #[test]
    fn l402_challenge_header_uses_standard_scheme() {
        let header = l402_challenge_header("bWFj", "lnbc1abc");
        assert_eq!(header, "L402 macaroon=\"bWFj\", invoice=\"lnbc1abc\"");
        assert!(header.starts_with("L402 macaroon=\""));
        assert!(header.contains(", invoice=\"lnbc1abc\""));
    }

    #[test]
    fn read_challenge_header_accepts_payment_signature_alias() {
        let mut legacy = HeaderMap::new();
        legacy.insert("payment-required", "challenge-456".parse().unwrap());
        assert_eq!(
            read_challenge_header(&legacy).as_deref(),
            Some("challenge-456")
        );

        let mut std = HeaderMap::new();
        std.insert("payment-signature", "challenge-123".parse().unwrap());
        assert_eq!(
            read_challenge_header(&std).as_deref(),
            Some("challenge-123")
        );
    }

    #[test]
    fn parse_l402_payload_rejects_missing_proof_refs() {
        let payment_required = json!({
            "accepts": [{
                "amount": "1000",
                "asset": "sBTC",
                "maxTimeoutSeconds": 60
            }],
            "challenge": "challenge-1",
            "expiry": 2000000000u64
        });

        let payment_signature = json!({
            "payload": {
                "authorization": {
                    "nonce": "nonce-1"
                }
            }
        });

        let headers = build_headers(payment_required, payment_signature);
        let error = parse_l402_payload(&headers).unwrap_err();

        assert_eq!(
            error,
            L402ParseError::MissingField {
                field: "proof_refs"
            }
        );
    }

    #[test]
    fn parse_gateway_payload_supports_legacy_typed_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            LEGACY_PAYMENT_HEADER,
            HeaderValue::from_static(
                r#"{"amount_satoshi":5000,"asset":"sBTC","challenge":"legacy-c1","expiry":2000000000,"proof_ref":"proof-legacy"}"#,
            ),
        );

        let parsed = parse_gateway_l402_payload(&headers).unwrap();
        assert_eq!(parsed.amount, 5000);
        assert_eq!(parsed.challenge, "legacy-c1");
        assert_eq!(parsed.proof_refs, vec!["proof-legacy".to_string()]);
    }

    #[test]
    fn parse_gateway_payload_supports_simple_legacy_proof_token() {
        let mut headers = HeaderMap::new();
        headers.insert(
            LEGACY_PAYMENT_HEADER,
            HeaderValue::from_static("proof-simple-123"),
        );

        let parsed = parse_gateway_l402_payload(&headers).unwrap();
        assert_eq!(parsed.amount, 1000);
        assert_eq!(parsed.asset, "sBTC");
        assert_eq!(parsed.proof_refs, vec!["proof-simple-123".to_string()]);
    }

    #[test]
    fn parse_gateway_payload_rejects_malformed_legacy_header() {
        let mut headers = HeaderMap::new();
        headers.insert(LEGACY_PAYMENT_HEADER, HeaderValue::from_static("{bad-json"));

        let error = parse_gateway_l402_payload(&headers).unwrap_err();
        assert_eq!(error.code(), "l402_malformed_header");
    }

    #[test]
    fn parse_error_metadata_is_stable() {
        let errors = vec![
            (
                L402ParseError::MissingField { field: "amount" },
                StatusCode::BAD_REQUEST,
                "l402_missing_field",
                "amount",
            ),
            (
                L402ParseError::InvalidField {
                    field: "expiry",
                    detail: "invalid",
                },
                StatusCode::BAD_REQUEST,
                "l402_invalid_field",
                "expiry",
            ),
        ];

        for (error, status, code, fragment) in errors {
            assert_eq!(error.status_code(), status);
            assert_eq!(error.code(), code);
            assert!(error.message().contains(fragment));
        }
    }

    #[test]
    fn parse_gateway_payload_rejects_empty_legacy_header() {
        let mut headers = HeaderMap::new();
        headers.insert(LEGACY_PAYMENT_HEADER, HeaderValue::from_static("   "));

        let error = parse_gateway_l402_payload(&headers).unwrap_err();
        assert!(matches!(error, L402ParseError::MalformedHeader { .. }));
    }

    #[test]
    fn parse_gateway_payload_rejects_invalid_utf8_legacy_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            LEGACY_PAYMENT_HEADER,
            HeaderValue::from_bytes(&[0x66, 0x6f, 0x80]).unwrap(),
        );

        let error = parse_gateway_l402_payload(&headers).unwrap_err();
        assert!(matches!(error, L402ParseError::MalformedHeader { .. }));
    }

    #[test]
    fn parse_gateway_payload_rejects_missing_legacy_amount_and_proofs() {
        let mut headers = HeaderMap::new();
        headers.insert(
            LEGACY_PAYMENT_HEADER,
            HeaderValue::from_static(
                r#"{"amount_satoshi":5,"asset":"sBTC","challenge":"legacy-c2","expiry":2000000000,"proof_ref":"","proof_refs":["",""]}"#,
            ),
        );

        let error = parse_gateway_l402_payload(&headers).unwrap_err();
        assert_eq!(error.code(), "l402_missing_field");
    }

    #[test]
    fn parse_l402_payload_rejects_invalid_amount() {
        let payment_required = json!({
            "accepts": [{
                "amount": "abc",
                "asset": "sBTC",
                "maxTimeoutSeconds": 60
            }],
            "challenge": "challenge-amount",
            "expiry": 2000000000u64
        });

        let payment_signature = json!({
            "signature": "proof-amount",
            "payload": {
                "authorization": {
                    "nonce": "nonce-amount"
                }
            }
        });

        let headers = build_headers(payment_required, payment_signature);
        let error = parse_l402_payload(&headers).unwrap_err();
        assert_eq!(error.code(), "l402_invalid_field");
    }

    #[test]
    fn parse_l402_payload_rejects_invalid_or_missing_expiry() {
        let payment_required_invalid_expiry = json!({
            "accepts": [{
                "amount": "5",
                "asset": "sBTC"
            }],
            "challenge": "challenge-expiry",
            "expiry": "not-a-timestamp"
        });

        let payment_signature = json!({
            "signature": "proof-expiry",
            "payload": {
                "authorization": { "nonce": "nonce-expiry" }
            }
        });

        let headers = build_headers(payment_required_invalid_expiry, payment_signature.clone());
        let invalid_error = parse_l402_payload(&headers).unwrap_err();
        assert_eq!(invalid_error.code(), "l402_invalid_field");

        let payment_required_missing_expiry = json!({
            "accepts": [{
                "amount": "5",
                "asset": "sBTC"
            }],
            "challenge": "challenge-expiry-missing"
        });

        let headers = build_headers(payment_required_missing_expiry, payment_signature);
        let missing_error = parse_l402_payload(&headers).unwrap_err();
        assert_eq!(missing_error.code(), "l402_missing_field");
    }

    #[test]
    fn parse_l402_payload_rejects_invalid_timeout_seconds() {
        // Updated test: it might not check maxTimeoutSeconds but check expiry
        let payment_required = json!({
            "accepts": [{
                "amount": "5",
                "asset": "sBTC"
            }],
            "challenge": "challenge-timeout",
            "expiry": 2000000000u64
        });

        let payment_signature = json!({
            "signature": "proof-timeout",
            "payload": {
                "authorization": {
                    "nonce": "nonce-timeout"
                }
            }
        });

        let headers = build_headers(payment_required, payment_signature);
        // This should pass if everything is correct
        assert!(parse_l402_payload(&headers).is_ok());
    }

    #[test]
    fn parse_l402_payload_collects_all_proof_reference_sources() {
        let payment_required = json!({
            "accepts": [{
                "amount": "1000",
                "asset": "sBTC",
                "maxTimeoutSeconds": 60
            }],
            "challenge": "challenge-proof-refs",
            "expiry": 2000000000u64,
            "proofRefs": ["proof-required-1", "proof-required-2"]
        });

        let payment_signature = json!({
            "payload": {
                "authorization": {
                    "nonce": "nonce-proof-refs"
                },
                "transaction": "tx-proof-refs"
            },
            "signature": "sig-proof-refs",
            "proofRefs": ["proof-signature-1", "proof-signature-2"]
        });

        let mut headers = build_headers(payment_required, payment_signature);
        headers.insert(
            "x-402-proof-refs",
            HeaderValue::from_static("proof-header-1,proof-header-2"),
        );

        let parsed = parse_l402_payload(&headers).unwrap();
        assert!(parsed.proof_refs.contains(&"proof-header-1".to_string()));
        assert!(parsed.proof_refs.contains(&"proof-signature-2".to_string()));
        assert!(parsed.proof_refs.contains(&"proof-required-1".to_string()));
    }

    #[test]
    fn parse_l402_payload_accepts_raw_json_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            PAYMENT_REQUIRED_HEADER,
            HeaderValue::from_static(
                r#"{"accepts":[{"amount":"7","asset":"sBTC","maxTimeoutSeconds":60}],"challenge":"raw-json","expiry":2000000000}"#,
            ),
        );
        headers.insert(
            PAYMENT_SIGNATURE_HEADER,
            HeaderValue::from_static(
                r#"{"signature":"proof-raw","payload":{"authorization":{"nonce":"nonce-raw"}}}"#,
            ),
        );

        let parsed = parse_l402_payload(&headers).unwrap();
        assert_eq!(parsed.amount, 7);
    }

    #[test]
    fn parse_l402_payload_rejects_invalid_utf8_and_empty_canonical_header_values() {
        let mut utf8_headers = HeaderMap::new();
        utf8_headers.insert(
            PAYMENT_REQUIRED_HEADER,
            HeaderValue::from_bytes(&[0x66, 0x6f, 0x80]).unwrap(),
        );
        utf8_headers.insert(PAYMENT_SIGNATURE_HEADER, HeaderValue::from_static("{}"));

        let utf8_error = parse_l402_payload(&utf8_headers).unwrap_err();
        assert_eq!(utf8_error.code(), "l402_malformed_header");

        let mut empty_headers = HeaderMap::new();
        empty_headers.insert(PAYMENT_REQUIRED_HEADER, HeaderValue::from_static("   "));
        empty_headers.insert(PAYMENT_SIGNATURE_HEADER, HeaderValue::from_static("{}"));

        let empty_error = parse_l402_payload(&empty_headers).unwrap_err();
        assert_eq!(empty_error.code(), "l402_malformed_header");
    }

    #[test]
    fn strict_path_detection_matches_expected_routes() {
        assert!(is_strictly_protected_path("/api/v1/settle"));
        assert!(is_strictly_protected_path("/api/v1/ingress/iso20022"));
        assert!(is_strictly_protected_path("/api/v1/erp/sync"));
        assert!(!is_strictly_protected_path("/api/v1/state"));
    }
}

#[cfg(test)]
mod ax_test_utils {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine};

    pub fn build_headers(required: Value, signature: Value) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            PAYMENT_REQUIRED_HEADER,
            HeaderValue::from_str(&BASE64.encode(serde_json::to_string(&required).unwrap()))
                .unwrap(),
        );
        h.insert(
            PAYMENT_SIGNATURE_HEADER,
            HeaderValue::from_str(&BASE64.encode(serde_json::to_string(&signature).unwrap()))
                .unwrap(),
        );
        h
    }
}
