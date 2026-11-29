//! Multilateral obligation netting (ISO 20022 / CBPR+ batch-clearing pass).
//!
//! A deterministic batch-clearing layer over `lib_conxian_core::jubilee::netting`.
//! It maps translated ISO 20022 routing events into obligations, cancels
//! circular institutional positions, and returns only the residual net deltas
//! for final Bitcoin-anchored settlement. Gross obligations are preserved by
//! the caller; netting never mutates the ingress ledger.

use crate::iso20022::Iso20022RoutingEvent;
use lib_conxian_core::jubilee::netting::{
    net, CurrencyCode, NettingError, NettingSet, Obligation, ResidualObligation,
};

/// A batch of same-currency obligations ready for the netting pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NettingBatch {
    pub currency: CurrencyCode,
    pub obligations: Vec<Obligation>,
}

/// Batch construction errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchError {
    /// Currency is not a 3-letter ISO 4217 code.
    Currency(String),
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Currency(code) => write!(f, "invalid currency code: {code}"),
        }
    }
}

impl std::error::Error for BatchError {}

fn currency_code(code: &str) -> Result<CurrencyCode, BatchError> {
    let bytes = code.as_bytes();
    if bytes.len() != 3 {
        return Err(BatchError::Currency(code.to_string()));
    }
    Ok([bytes[0], bytes[1], bytes[2]])
}

impl NettingBatch {
    /// Build a batch from translated ISO 20022 routing events. The obligation id
    /// prefers the SWIFT gpi UETR, then `EndToEndId`, then `MessageId`.
    pub fn from_events(
        currency: &str,
        events: &[Iso20022RoutingEvent],
    ) -> Result<Self, BatchError> {
        let code = currency_code(currency)?;
        let obligations = events
            .iter()
            .map(|event| {
                let id = event
                    .uetr
                    .clone()
                    .or_else(|| event.end_to_end_id.clone())
                    .unwrap_or_else(|| event.message_id.clone());
                Obligation {
                    id,
                    debtor: event.debtor.clone(),
                    creditor: event.creditor.clone(),
                    amount_minor: event.amount_minor,
                    currency: code,
                }
            })
            .collect();
        Ok(Self {
            currency: code,
            obligations,
        })
    }

    /// Run the deterministic netting pass.
    pub fn settle(&self) -> Result<NettingSet, NettingError> {
        net(self.currency, &self.obligations)
    }

    /// The residual-only deltas to settle (cancelled obligations excluded).
    pub fn residuals(&self) -> Result<Vec<ResidualObligation>, NettingError> {
        Ok(self.settle()?.residuals)
    }

    /// The canonical netting digest (order-invariant).
    pub fn digest(&self) -> Result<[u8; 32], NettingError> {
        Ok(self.settle()?.digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso20022::{Iso20022MessageType, Iso20022RoutingEvent};

    fn event(uetr: &str, debtor: &str, creditor: &str, amount_minor: u64) -> Iso20022RoutingEvent {
        Iso20022RoutingEvent {
            schema: "pacs.008",
            message_type: Iso20022MessageType::Pacs008,
            message_id: format!("msg-{uetr}"),
            instruction_id: None,
            end_to_end_id: None,
            uetr: Some(uetr.to_string()),
            amount_minor,
            amount_scale: 0,
            currency: "USD".to_string(),
            debtor: debtor.to_string(),
            creditor: creditor.to_string(),
            debtor_account: None,
            creditor_account: None,
            debtor_agent: None,
            creditor_agent: None,
            settlement_date: None,
            payload_sha256: "00".repeat(32),
        }
    }

    #[test]
    fn maps_uetr_to_obligation_id() {
        let batch = NettingBatch::from_events("USD", &[event("u1", "A", "B", 100)]).unwrap();
        assert_eq!(batch.obligations[0].id, "u1");
        assert_eq!(batch.obligations[0].amount_minor, 100);
    }

    #[test]
    fn bilateral_nets_to_delta() {
        let batch = NettingBatch::from_events(
            "USD",
            &[event("u1", "A", "B", 100), event("u2", "B", "A", 60)],
        )
        .unwrap();
        let set = batch.settle().unwrap();
        assert_eq!(set.gross_minor, 160);
        assert_eq!(set.net_minor, 40);
        assert_eq!(set.cancelled_minor, 120);
        assert_eq!(set.residuals.len(), 1);
        assert_eq!(set.residuals[0].amount_minor, 40);
    }

    #[test]
    fn cycle_cancels_completely() {
        let batch = NettingBatch::from_events(
            "USD",
            &[
                event("u1", "A", "B", 100),
                event("u2", "B", "C", 100),
                event("u3", "C", "A", 100),
            ],
        )
        .unwrap();
        let set = batch.settle().unwrap();
        assert!(set.residuals.is_empty());
        assert_eq!(set.net_minor, 0);
        assert_eq!(set.cancelled_minor, 300);
    }

    #[test]
    fn digest_is_order_invariant() {
        let a = NettingBatch::from_events(
            "USD",
            &[
                event("u1", "A", "B", 100),
                event("u2", "B", "C", 50),
                event("u3", "C", "A", 25),
            ],
        )
        .unwrap();
        let b = NettingBatch::from_events(
            "USD",
            &[
                event("u3", "C", "A", 25),
                event("u1", "A", "B", 100),
                event("u2", "B", "C", 50),
            ],
        )
        .unwrap();
        assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    }

    #[test]
    fn rejects_non_iso_currency() {
        assert_eq!(
            NettingBatch::from_events("USDD", &[]).err(),
            Some(BatchError::Currency("USDD".to_string()))
        );
    }
}
