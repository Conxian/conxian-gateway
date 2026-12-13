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

use axum::{extract::Extension, http::StatusCode, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Mounts the read-only lease policy and quote routes when truthy.
pub const LIQUIDITY_LEASE_ENABLED_ENV: &str = "LIQUIDITY_LEASE_ENABLED";
/// Optional JSON policy. Invalid JSON falls back to the conservative default.
pub const LIQUIDITY_LEASE_POLICY_JSON_ENV: &str = "LIQUIDITY_LEASE_POLICY_JSON";
/// Governing decision record for this surface.
pub const DECISION_REFERENCE: &str = "RFC-042R (BOS-DEC-2026-12-09-RFC042)";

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

pub async fn policy_handler(
    Extension(policy): Extension<Arc<LeasePolicy>>,
) -> Json<LeasePolicyView> {
    Json(policy.view())
}

pub async fn quote_handler(
    Extension(policy): Extension<Arc<LeasePolicy>>,
    Json(terms): Json<LeaseTerms>,
) -> impl IntoResponse {
    let decision = quote(&terms, &policy);
    let status = match &decision {
        LeaseDecision::Accepted { .. } => StatusCode::OK,
        LeaseDecision::Rejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
    };
    (status, Json(decision))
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
}
