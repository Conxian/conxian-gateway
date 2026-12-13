//! Non-custodial Lightning liquidity lease policy and quoting.
//!
//! Conxian buys inbound capacity; the counterparty keeps custody of its funds
//! and can close the channel unilaterally. This module only validates and
//! prices a proposed lease. It never holds keys, opens channels, moves sats, or
//! persists a transferable claim.
//!
//! RFC-042R (`BOS-DEC-2026-12-09-RFC042`) accepts the lease and rejects
//! principal-plus-return, revenue-share, pooled commitments, and transferable
//! receipts. Those structures are rejected here by construction, not by
//! convention.

use async_trait::async_trait;
use axum::{
    extract::Extension,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Mounts the read-only lease policy and quote routes when truthy.
pub const LIQUIDITY_LEASE_ENABLED_ENV: &str = "LIQUIDITY_LEASE_ENABLED";
/// Optional JSON policy. Invalid JSON falls back to the conservative default.
pub const LIQUIDITY_LEASE_POLICY_JSON_ENV: &str = "LIQUIDITY_LEASE_POLICY_JSON";
/// Governing decision record for this surface.
pub const DECISION_REFERENCE: &str = "RFC-042R (BOS-DEC-2026-12-09-RFC042)";
/// Optional quote-only market endpoint (Lightning Pool / Amboss Magma or an
/// equivalent venue). Unset means no market quote is requested.
pub const LIQUIDITY_LEASE_MARKET_URL_ENV: &str = "LIQUIDITY_LEASE_MARKET_URL";
/// Bearer token for the market endpoint. It is read from the environment and
/// never logged. A URL without a token fails closed.
pub const LIQUIDITY_LEASE_MARKET_TOKEN_ENV: &str = "LIQUIDITY_LEASE_MARKET_TOKEN";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CounterpartyClass {
    /// Professional/accredited counterparty. The only class allowed to pay a
    /// lease fee until a written counsel opinion and a licensed retail partner.
    Professional,
    Retail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseStructure {
    /// Fixed fee for a fixed term; capacity returns to the counterparty at
    /// expiry. This is the only accepted structure.
    FixedFeeService,
    PrincipalPlusReturn,
    RevenueShare,
    PooledCommitment,
    TransferableReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseTerms {
    pub counterparty: CounterpartyClass,
    pub structure: LeaseStructure,
    pub capacity_sats: u64,
    pub term_days: u32,
    pub fee_sats: u64,
    /// True if the counterparty is promised its principal back.
    #[serde(default)]
    pub principal_guaranteed: bool,
    /// True if the position can be sold or transferred.
    #[serde(default)]
    pub transferable: bool,
    /// ISO 3166-1 alpha-2 country of the counterparty, if known.
    #[serde(default)]
    pub jurisdiction: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LeasePolicy {
    pub max_term_days: u32,
    pub min_capacity_sats: u64,
    pub max_capacity_sats: u64,
    pub max_fee_bps: u16,
    /// Retail fee-bearing leases stay rejected until a written counsel opinion
    /// and, if required, a licensed partner are in place.
    pub retail_fee_leases_allowed: bool,
    /// Empty means "no allowlist configured"; professional counterparties are
    /// still subject to sanctions and jurisdiction screening out of band.
    pub allowed_jurisdictions: Vec<String>,
}

impl Default for LeasePolicy {
    fn default() -> Self {
        Self {
            max_term_days: 365,
            min_capacity_sats: 1_000_000,
            max_capacity_sats: 500_000_000,
            max_fee_bps: 500,
            retail_fee_leases_allowed: false,
            allowed_jurisdictions: Vec::new(),
        }
    }
}

impl LeasePolicy {
    /// Reads `LIQUIDITY_LEASE_POLICY_JSON`, falling back to the conservative
    /// default on absence or invalid JSON.
    pub fn from_env() -> Self {
        let Ok(raw) = std::env::var(LIQUIDITY_LEASE_POLICY_JSON_ENV) else {
            return Self::default();
        };
        match serde_json::from_str::<LeasePolicy>(&raw) {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(
                    "invalid {LIQUIDITY_LEASE_POLICY_JSON_ENV}; using conservative default: {error}"
                );
                Self::default()
            }
        }
    }

    pub fn view(&self) -> LeasePolicyView {
        LeasePolicyView {
            reference: DECISION_REFERENCE,
            custody: "counterparty",
            accepted_structure: "fixed_fee_service",
            principal_guarantee: false,
            transferable_claim: false,
            pooling: false,
            retail_fee_leases_allowed: self.retail_fee_leases_allowed,
            max_term_days: self.max_term_days,
            min_capacity_sats: self.min_capacity_sats,
            max_capacity_sats: self.max_capacity_sats,
            max_fee_bps: self.max_fee_bps,
            prohibited_structures: vec![
                "principal_plus_return",
                "revenue_share",
                "pooled_commitment",
                "transferable_receipt",
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeasePolicyView {
    pub reference: &'static str,
    pub custody: &'static str,
    pub accepted_structure: &'static str,
    pub principal_guarantee: bool,
    pub transferable_claim: bool,
    pub pooling: bool,
    pub retail_fee_leases_allowed: bool,
    pub max_term_days: u32,
    pub min_capacity_sats: u64,
    pub max_capacity_sats: u64,
    pub max_fee_bps: u16,
    pub prohibited_structures: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseQuote {
    pub capacity_sats: u64,
    pub term_days: u32,
    pub fee_sats: u64,
    pub fee_bps: u16,
    pub counterparty: CounterpartyClass,
    pub structure: LeaseStructure,
    /// Always `counterparty`; the gateway never takes custody.
    pub custody: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseViolation {
    PrincipalPlusReturn,
    RevenueShare,
    PooledCommitment,
    TransferableReceipt,
    PrincipalGuarantee,
    RetailFeeLease,
    TermOutOfBounds,
    CapacityOutOfBounds,
    ZeroFee,
    FeeOutOfBounds,
    JurisdictionNotAllowed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum LeaseDecision {
    Accepted { quote: LeaseQuote },
    Rejected { violations: Vec<LeaseViolation> },
}

/// Returns true when the lease routes should be mounted.
pub fn enabled() -> bool {
    truthy(std::env::var(LIQUIDITY_LEASE_ENABLED_ENV).ok())
}

fn truthy(value: Option<String>) -> bool {
    matches!(
        value.as_deref().map(str::trim),
        Some("1" | "true" | "TRUE" | "yes" | "on")
    )
}

fn push_unique(violations: &mut Vec<LeaseViolation>, violation: LeaseViolation) {
    if !violations.contains(&violation) {
        violations.push(violation);
    }
}

/// Deterministic, pure lease validation and pricing. No I/O, no clock, no
/// persistence, no key material.
pub fn quote(terms: &LeaseTerms, policy: &LeasePolicy) -> LeaseDecision {
    let mut violations = Vec::new();

    match terms.structure {
        LeaseStructure::FixedFeeService => {}
        LeaseStructure::PrincipalPlusReturn => {
            push_unique(&mut violations, LeaseViolation::PrincipalPlusReturn)
        }
        LeaseStructure::RevenueShare => push_unique(&mut violations, LeaseViolation::RevenueShare),
        LeaseStructure::PooledCommitment => {
            push_unique(&mut violations, LeaseViolation::PooledCommitment)
        }
        LeaseStructure::TransferableReceipt => {
            push_unique(&mut violations, LeaseViolation::TransferableReceipt)
        }
    }

    if terms.principal_guaranteed {
        push_unique(&mut violations, LeaseViolation::PrincipalGuarantee);
    }
    if terms.transferable {
        push_unique(&mut violations, LeaseViolation::TransferableReceipt);
    }
    if terms.counterparty == CounterpartyClass::Retail && !policy.retail_fee_leases_allowed {
        push_unique(&mut violations, LeaseViolation::RetailFeeLease);
    }
    if terms.term_days == 0 || terms.term_days > policy.max_term_days {
        push_unique(&mut violations, LeaseViolation::TermOutOfBounds);
    }
    if terms.capacity_sats < policy.min_capacity_sats
        || terms.capacity_sats > policy.max_capacity_sats
    {
        push_unique(&mut violations, LeaseViolation::CapacityOutOfBounds);
    }

    let fee_bps = if terms.capacity_sats == 0 {
        0
    } else {
        ((terms.fee_sats as u128 * 10_000) / terms.capacity_sats as u128).min(u16::MAX as u128)
            as u16
    };
    if terms.fee_sats == 0 {
        push_unique(&mut violations, LeaseViolation::ZeroFee);
    } else if fee_bps > policy.max_fee_bps {
        push_unique(&mut violations, LeaseViolation::FeeOutOfBounds);
    }

    if !policy.allowed_jurisdictions.is_empty() {
        let allowed = terms
            .jurisdiction
            .as_deref()
            .map(|jurisdiction| {
                policy
                    .allowed_jurisdictions
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(jurisdiction.trim()))
            })
            .unwrap_or(false);
        if !allowed {
            push_unique(&mut violations, LeaseViolation::JurisdictionNotAllowed);
        }
    }

    if violations.is_empty() {
        LeaseDecision::Accepted {
            quote: LeaseQuote {
                capacity_sats: terms.capacity_sats,
                term_days: terms.term_days,
                fee_sats: terms.fee_sats,
                fee_bps,
                counterparty: terms.counterparty,
                structure: terms.structure,
                custody: "counterparty".to_string(),
            },
        }
    } else {
        LeaseDecision::Rejected { violations }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemandInputs {
    pub monthly_payments: u64,
    pub avg_payment_sats: u64,
    /// Target share of monthly volume held as inbound capacity, in bps.
    pub cover_ratio_bps: u16,
}

/// Required inbound capacity for a target payment volume. Pure; no I/O.
pub fn required_inbound_sats(inputs: &DemandInputs) -> u64 {
    let volume = (inputs.monthly_payments as u128).saturating_mul(inputs.avg_payment_sats as u128);
    let required = volume.saturating_mul(inputs.cover_ratio_bps as u128) / 10_000;
    required.min(u64::MAX as u128) as u64
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteResponse {
    pub decision: LeaseDecision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_quote: Option<MarketQuote>,
}

/// A quote-only view of an external liquidity venue. The gateway never sends
/// keys, opens a channel, or moves funds on the strength of this quote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketQuote {
    pub venue: String,
    pub capacity_sats: u64,
    pub fee_sats: u64,
    pub term_days: u32,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketError {
    Unavailable,
    Timeout,
    BadResponse,
}

/// Quote-only market adapter. Implementations must be read-only: no keys, no
/// channel opening, no fund movement, no persistence.
#[async_trait]
pub trait LeaseMarket: Send + Sync {
    async fn quote(&self, terms: &LeaseTerms) -> Result<Option<MarketQuote>, MarketError>;
}

pub struct HttpLeaseMarket {
    client: reqwest::Client,
    url: String,
    token: Option<String>,
}

impl HttpLeaseMarket {
    pub fn new(url: String, token: Option<String>) -> Self {
        Self::with_timeout(url, token, Duration::from_secs(2))
    }

    pub fn with_timeout(url: String, token: Option<String>, timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client, url, token }
    }
}

#[async_trait]
impl LeaseMarket for HttpLeaseMarket {
    async fn quote(&self, terms: &LeaseTerms) -> Result<Option<MarketQuote>, MarketError> {
        let Some(token) = self.token.as_deref() else {
            tracing::warn!(
                "{LIQUIDITY_LEASE_MARKET_URL_ENV} is set without \
                 {LIQUIDITY_LEASE_MARKET_TOKEN_ENV}; failing closed"
            );
            return Err(MarketError::Unavailable);
        };
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(token)
            .json(terms)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    MarketError::Timeout
                } else {
                    MarketError::Unavailable
                }
            })?;
        match response.status() {
            status if status.is_success() => {}
            reqwest::StatusCode::TOO_MANY_REQUESTS => return Err(MarketError::Unavailable),
            _ => return Err(MarketError::BadResponse),
        }
        let quote = response
            .json::<MarketQuote>()
            .await
            .map_err(|_| MarketError::BadResponse)?;
        Ok(Some(quote))
    }
}

/// Test and local-only market. It returns a fixed quote or a fixed error.
pub struct InMemoryMarket {
    pub quote: Option<MarketQuote>,
    pub error: Option<MarketError>,
}

#[async_trait]
impl LeaseMarket for InMemoryMarket {
    async fn quote(&self, _terms: &LeaseTerms) -> Result<Option<MarketQuote>, MarketError> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.quote.clone()),
        }
    }
}

/// Builds the market adapter from `LIQUIDITY_LEASE_MARKET_URL`. A URL without a
/// token is still constructed; the adapter fails closed when called.
pub fn market_from_env() -> Option<Arc<dyn LeaseMarket>> {
    let url = std::env::var(LIQUIDITY_LEASE_MARKET_URL_ENV).ok()?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let token = std::env::var(LIQUIDITY_LEASE_MARKET_TOKEN_ENV).ok();
    Some(Arc::new(HttpLeaseMarket::new(url.to_string(), token)))
}

fn validate_market_quote(terms: &LeaseTerms, quote: &MarketQuote) -> Result<(), &'static str> {
    if quote.venue.trim().is_empty() {
        return Err("empty_venue");
    }
    if quote.capacity_sats != terms.capacity_sats {
        return Err("capacity_mismatch");
    }
    if quote.term_days != terms.term_days {
        return Err("term_mismatch");
    }
    if quote.fee_sats > terms.fee_sats {
        return Err("fee_exceeds_max");
    }
    Ok(())
}

pub async fn policy_handler(
    Extension(policy): Extension<Arc<LeasePolicy>>,
) -> Json<LeasePolicyView> {
    Json(policy.view())
}

pub async fn quote_handler(
    Extension(policy): Extension<Arc<LeasePolicy>>,
    Extension(market): Extension<Option<Arc<dyn LeaseMarket>>>,
    Json(terms): Json<LeaseTerms>,
) -> Response {
    let decision = quote(&terms, &policy);
    if matches!(&decision, LeaseDecision::Rejected { .. }) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(QuoteResponse {
                decision,
                market_quote: None,
            }),
        )
            .into_response();
    }

    let market_quote = match market {
        None => None,
        Some(market) => match market.quote(&terms).await {
            Ok(quote) => {
                if let Some(quote) = quote.as_ref() {
                    if let Err(detail) = validate_market_quote(&terms, quote) {
                        return (
                            StatusCode::BAD_GATEWAY,
                            Json(json!({
                                "error": "lease_market_invalid_quote",
                                "detail": detail,
                            })),
                        )
                            .into_response();
                    }
                }
                quote
            }
            Err(MarketError::Timeout) => {
                return (
                    StatusCode::GATEWAY_TIMEOUT,
                    Json(json!({ "error": "lease_market_timeout" })),
                )
                    .into_response()
            }
            Err(MarketError::Unavailable) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "error": "lease_market_unavailable" })),
                )
                    .into_response()
            }
            Err(MarketError::BadResponse) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": "lease_market_bad_response" })),
                )
                    .into_response()
            }
        },
    };

    (
        StatusCode::OK,
        Json(QuoteResponse {
            decision,
            market_quote,
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn professional_terms() -> LeaseTerms {
        LeaseTerms {
            counterparty: CounterpartyClass::Professional,
            structure: LeaseStructure::FixedFeeService,
            capacity_sats: 10_000_000,
            term_days: 90,
            fee_sats: 50_000,
            principal_guaranteed: false,
            transferable: false,
            jurisdiction: Some("ZA".to_string()),
        }
    }

    fn rejected_violations(decision: LeaseDecision) -> Vec<LeaseViolation> {
        match decision {
            LeaseDecision::Rejected { violations } => violations,
            LeaseDecision::Accepted { quote } => {
                panic!("expected rejection, got acceptance: {quote:?}")
            }
        }
    }

    #[test]
    fn professional_fixed_fee_is_accepted() {
        let decision = quote(&professional_terms(), &LeasePolicy::default());
        match decision {
            LeaseDecision::Accepted { quote } => {
                assert_eq!(quote.fee_bps, 50);
                assert_eq!(quote.custody, "counterparty");
                assert_eq!(quote.structure, LeaseStructure::FixedFeeService);
            }
            other => panic!("expected acceptance, got {other:?}"),
        }
    }

    #[test]
    fn retail_fee_lease_is_rejected() {
        let mut terms = professional_terms();
        terms.counterparty = CounterpartyClass::Retail;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::RetailFeeLease));
    }

    #[test]
    fn principal_plus_return_is_rejected() {
        let mut terms = professional_terms();
        terms.structure = LeaseStructure::PrincipalPlusReturn;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::PrincipalPlusReturn));
    }

    #[test]
    fn revenue_share_is_rejected() {
        let mut terms = professional_terms();
        terms.structure = LeaseStructure::RevenueShare;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::RevenueShare));
    }

    #[test]
    fn pooled_commitment_is_rejected() {
        let mut terms = professional_terms();
        terms.structure = LeaseStructure::PooledCommitment;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::PooledCommitment));
    }

    #[test]
    fn transferable_receipt_is_rejected_by_structure_and_flag() {
        let mut terms = professional_terms();
        terms.structure = LeaseStructure::TransferableReceipt;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::TransferableReceipt));

        let mut terms = professional_terms();
        terms.transferable = true;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::TransferableReceipt));
    }

    #[test]
    fn principal_guarantee_is_rejected() {
        let mut terms = professional_terms();
        terms.principal_guaranteed = true;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::PrincipalGuarantee));
    }

    #[test]
    fn term_bounds_are_enforced() {
        let policy = LeasePolicy::default();
        for term_days in [0, policy.max_term_days + 1] {
            let mut terms = professional_terms();
            terms.term_days = term_days;
            let violations = rejected_violations(quote(&terms, &policy));
            assert!(violations.contains(&LeaseViolation::TermOutOfBounds));
        }
    }

    #[test]
    fn capacity_bounds_are_enforced() {
        let policy = LeasePolicy::default();
        for capacity_sats in [policy.min_capacity_sats - 1, policy.max_capacity_sats + 1] {
            let mut terms = professional_terms();
            terms.capacity_sats = capacity_sats;
            terms.fee_sats = 1;
            let violations = rejected_violations(quote(&terms, &policy));
            assert!(violations.contains(&LeaseViolation::CapacityOutOfBounds));
        }
    }

    #[test]
    fn fee_bounds_are_enforced() {
        let policy = LeasePolicy::default();
        let mut terms = professional_terms();
        terms.fee_sats = terms.capacity_sats / 100; // 100 bps
        assert!(matches!(
            quote(&terms, &policy),
            LeaseDecision::Accepted { .. }
        ));

        terms.fee_sats = terms.capacity_sats / 10; // 1000 bps > 500
        let violations = rejected_violations(quote(&terms, &policy));
        assert!(violations.contains(&LeaseViolation::FeeOutOfBounds));
    }

    #[test]
    fn zero_fee_is_rejected() {
        let mut terms = professional_terms();
        terms.fee_sats = 0;
        let violations = rejected_violations(quote(&terms, &LeasePolicy::default()));
        assert!(violations.contains(&LeaseViolation::ZeroFee));
    }

    #[test]
    fn jurisdiction_allowlist_is_enforced() {
        let policy = LeasePolicy {
            allowed_jurisdictions: vec!["ZA".to_string()],
            ..LeasePolicy::default()
        };
        let mut terms = professional_terms();
        terms.jurisdiction = Some("US".to_string());
        let violations = rejected_violations(quote(&terms, &policy));
        assert!(violations.contains(&LeaseViolation::JurisdictionNotAllowed));

        terms.jurisdiction = Some("za".to_string());
        assert!(matches!(
            quote(&terms, &policy),
            LeaseDecision::Accepted { .. }
        ));
    }

    #[test]
    fn quote_is_deterministic() {
        let terms = professional_terms();
        let policy = LeasePolicy::default();
        assert_eq!(quote(&terms, &policy), quote(&terms, &policy));
    }

    #[test]
    fn policy_view_declares_non_custody() {
        let view = LeasePolicy::default().view();
        assert_eq!(view.custody, "counterparty");
        assert_eq!(view.accepted_structure, "fixed_fee_service");
        assert!(!view.principal_guarantee);
        assert!(!view.transferable_claim);
        assert!(!view.pooling);
        assert!(!view.retail_fee_leases_allowed);
        assert_eq!(view.reference, DECISION_REFERENCE);
        assert!(view.prohibited_structures.contains(&"pooled_commitment"));
    }

    #[test]
    fn demand_sizing_is_proportional() {
        let inputs = DemandInputs {
            monthly_payments: 1_000,
            avg_payment_sats: 10_000,
            cover_ratio_bps: 10_000,
        };
        assert_eq!(required_inbound_sats(&inputs), 10_000_000);
        let half = DemandInputs {
            cover_ratio_bps: 5_000,
            ..inputs
        };
        assert_eq!(required_inbound_sats(&half), 5_000_000);
        let zero = DemandInputs {
            cover_ratio_bps: 0,
            ..inputs
        };
        assert_eq!(required_inbound_sats(&zero), 0);
    }

    #[test]
    fn demand_sizing_saturates() {
        let huge = DemandInputs {
            monthly_payments: u64::MAX,
            avg_payment_sats: u64::MAX,
            cover_ratio_bps: 10_000,
        };
        assert_eq!(required_inbound_sats(&huge), u64::MAX);
    }

    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use axum::routing::post;
    use axum::Router;
    use tower::ServiceExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn app(policy: LeasePolicy, market: Option<Arc<dyn LeaseMarket>>) -> Router {
        Router::new()
            .route("/quote", post(quote_handler))
            .layer(Extension(Arc::new(policy)))
            .layer(Extension(market))
    }

    async fn post_quote(app: Router, terms: &LeaseTerms) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method("POST")
            .uri("/quote")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(terms).expect("serialize terms"),
            ))
            .expect("build request");
        let response = app.oneshot(request).await.expect("call handler");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read body");
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        (status, body)
    }

    fn market_quote(terms: &LeaseTerms) -> MarketQuote {
        MarketQuote {
            venue: "magma".to_string(),
            capacity_sats: terms.capacity_sats,
            fee_sats: terms.fee_sats,
            term_days: terms.term_days,
            expires_at_unix: 1_800_000_000,
        }
    }

    #[tokio::test]
    async fn market_quote_is_attached_when_accepted() {
        let terms = professional_terms();
        let market = InMemoryMarket {
            quote: Some(market_quote(&terms)),
            error: None,
        };
        let (status, body) =
            post_quote(app(LeasePolicy::default(), Some(Arc::new(market))), &terms).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["decision"]["decision"].as_str(), Some("accepted"));
        assert_eq!(body["market_quote"]["venue"].as_str(), Some("magma"));
    }

    #[tokio::test]
    async fn market_unavailable_fails_closed() {
        let terms = professional_terms();
        let market = InMemoryMarket {
            quote: None,
            error: Some(MarketError::Unavailable),
        };
        let (status, body) =
            post_quote(app(LeasePolicy::default(), Some(Arc::new(market))), &terms).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"].as_str(), Some("lease_market_unavailable"));
    }

    #[tokio::test]
    async fn market_timeout_fails_closed() {
        let terms = professional_terms();
        let market = InMemoryMarket {
            quote: None,
            error: Some(MarketError::Timeout),
        };
        let (status, body) =
            post_quote(app(LeasePolicy::default(), Some(Arc::new(market))), &terms).await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(body["error"].as_str(), Some("lease_market_timeout"));
    }

    #[tokio::test]
    async fn market_quote_above_buyer_max_is_rejected() {
        let terms = professional_terms();
        let mut quote = market_quote(&terms);
        quote.fee_sats = terms.fee_sats + 1;
        let market = InMemoryMarket {
            quote: Some(quote),
            error: None,
        };
        let (status, body) =
            post_quote(app(LeasePolicy::default(), Some(Arc::new(market))), &terms).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["error"].as_str(), Some("lease_market_invalid_quote"));
        assert_eq!(body["detail"].as_str(), Some("fee_exceeds_max"));
    }

    #[tokio::test]
    async fn rejected_terms_do_not_call_the_market() {
        let mut terms = professional_terms();
        terms.counterparty = CounterpartyClass::Retail;
        let market = InMemoryMarket {
            quote: None,
            error: Some(MarketError::Unavailable),
        };
        let (status, body) =
            post_quote(app(LeasePolicy::default(), Some(Arc::new(market))), &terms).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["decision"]["decision"].as_str(), Some("rejected"));
        assert!(body["market_quote"].is_null());
    }

    #[tokio::test]
    async fn http_market_accepts_quote() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/quote"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "venue": "magma",
                "capacity_sats": 10_000_000u64,
                "fee_sats": 50_000u64,
                "term_days": 90u32,
                "expires_at_unix": 1_800_000_000u64
            })))
            .mount(&server)
            .await;

        let market =
            HttpLeaseMarket::new(format!("{}/quote", server.uri()), Some("token".to_string()));
        let quote = market
            .quote(&professional_terms())
            .await
            .expect("quote")
            .expect("some quote");
        assert_eq!(quote.venue, "magma");
        assert_eq!(quote.fee_sats, 50_000);
    }

    #[tokio::test]
    async fn http_market_maps_server_error_to_bad_response() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/quote"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let market =
            HttpLeaseMarket::new(format!("{}/quote", server.uri()), Some("token".to_string()));
        assert_eq!(
            market.quote(&professional_terms()).await.unwrap_err(),
            MarketError::BadResponse
        );
    }

    #[tokio::test]
    async fn http_market_maps_rate_limit_to_unavailable() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/quote"))
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;

        let market =
            HttpLeaseMarket::new(format!("{}/quote", server.uri()), Some("token".to_string()));
        assert_eq!(
            market.quote(&professional_terms()).await.unwrap_err(),
            MarketError::Unavailable
        );
    }

    #[tokio::test]
    async fn http_market_maps_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/quote"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(1_500)))
            .mount(&server)
            .await;

        let market = HttpLeaseMarket::with_timeout(
            format!("{}/quote", server.uri()),
            Some("token".to_string()),
            Duration::from_millis(200),
        );
        assert_eq!(
            market.quote(&professional_terms()).await.unwrap_err(),
            MarketError::Timeout
        );
    }

    #[tokio::test]
    async fn http_market_without_token_fails_closed() {
        let market = HttpLeaseMarket::new("http://127.0.0.1:9/quote".to_string(), None);
        assert_eq!(
            market.quote(&professional_terms()).await.unwrap_err(),
            MarketError::Unavailable
        );
    }
}
