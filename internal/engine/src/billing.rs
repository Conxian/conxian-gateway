// Pricing architecture: see Conxian/conxian-business ADR-009 — the gateway is the
// single monetization surface; market fee-bps feeds the gateway meter and nexus
// tiers are gateway entitlements (not separate bills).
//! Gateway MRR (Monthly Recurring Revenue) billing module.
//!
//! Tracks gateway service usage and generates per-period billing reports.
//! Designed for both self-hosted operators and managed gateway deployments.
//!
//! ## Architecture
//!
//! - **Usage counters**: relay messages, RWA verifications, settlement ops
//! - **Periodic rollups**: daily aggregation → monthly billing period
//! - **Tiered pricing**: self-hosted (zero-cost) vs managed (per-operation)
//! - **Export**: JSON billing reports for Stripe/accounting integration
//!
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Keep the public paths and calculator behavior; definitions are shared with
// Nexus through the immutable Core billing contract. These configured rates
// neither prove a paid entitlement nor authorize collection.
pub use lib_conxian_core::billing::gateway::{
    BILLING_PERIOD_SECONDS, ENTERPRISE_DISCOUNT_BPS, ENTERPRISE_RELAY_THRESHOLD,
    MANAGED_GATEWAY_BASE_FEE_CENTS, RELAY_MESSAGE_COST_CENTS, RWA_VERIFICATION_COST_CENTS,
    SETTLEMENT_OP_COST_CENTS,
};
pub use lib_conxian_core::billing::{billing_catalog, BillingCatalog};

// ---- Models ----

/// Gateway usage metrics for a billing period.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageMetrics {
    /// Number of relay messages processed.
    pub relay_messages: u64,
    /// Number of RWA verifications completed.
    pub rwa_verifications: u64,
    /// Number of settlement operations (DLC, Lightning, cross-chain).
    pub settlement_ops: u64,
    /// Number of Bitcoin blocks observed (shadow + listener).
    pub bitcoin_blocks_observed: u64,
    /// Number of Stacks blocks observed.
    pub stacks_blocks_observed: u64,
    /// Total satoshis relayed across NTT bridges.
    pub ntt_volume_sats: u64,
}

impl UsageMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn accumulate(&mut self, other: &Self) {
        self.relay_messages += other.relay_messages;
        self.rwa_verifications += other.rwa_verifications;
        self.settlement_ops += other.settlement_ops;
        self.bitcoin_blocks_observed += other.bitcoin_blocks_observed;
        self.stacks_blocks_observed += other.stacks_blocks_observed;
        self.ntt_volume_sats += other.ntt_volume_sats;
    }
}

/// Gateway deployment model — determines pricing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayDeployment {
    /// Operator runs their own Gateway; no fees.
    SelfHosted,
    /// Conxian-managed Gateway; per-operation billing.
    Managed,
}

impl GatewayDeployment {
    pub fn from_env() -> Self {
        match std::env::var("GATEWAY_DEPLOYMENT_MODEL")
            .unwrap_or_else(|_| "self_hosted".into())
            .to_lowercase()
            .as_str()
        {
            "managed" => Self::Managed,
            _ => Self::SelfHosted,
        }
    }
}

/// A billing period for MRR calculation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BillingPeriod {
    /// Unix timestamp of period start.
    pub start_unix: u64,
    /// Unix timestamp of period end.
    pub end_unix: u64,
    /// Deployment model for this period.
    pub deployment: GatewayDeployment,
}

impl BillingPeriod {
    pub fn current(deployment: GatewayDeployment) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let start = now - (now % BILLING_PERIOD_SECONDS);
        Self {
            start_unix: start,
            end_unix: start + BILLING_PERIOD_SECONDS,
            deployment,
        }
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs(self.end_unix - self.start_unix)
    }
}

/// Legacy configured-charge estimate for a period. It is not measured recurring
/// revenue, recognized revenue, an invoice or a payment/collection receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MrrReport {
    pub period: BillingPeriod,
    pub usage: UsageMetrics,
    /// Total cost in USD cents.
    pub total_cost_cents: u64,
    /// Line items breakdown.
    pub line_items: Vec<LineItem>,
    /// Whether enterprise discount applied.
    pub enterprise_discount_applied: bool,
    /// Discount in USD cents, on relay messages above the enterprise threshold.
    pub enterprise_discount_cents: u64,
}

/// Individual line item in a billing report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineItem {
    pub description: String,
    pub quantity: u64,
    pub unit_cost_cents: u64,
    pub subtotal_cents: u64,
}

// ---- Billing Calculator ----

/// Computes the legacy configured service-charge estimate from supplied usage.
/// The preserved API name does not establish MRR, payment or paid entitlement.
pub fn compute_mrr(period: BillingPeriod, usage: &UsageMetrics) -> MrrReport {
    let mut line_items = Vec::new();
    let mut total = 0u64;

    if period.deployment == GatewayDeployment::SelfHosted {
        return MrrReport {
            period,
            usage: usage.clone(),
            total_cost_cents: 0,
            line_items,
            enterprise_discount_applied: false,
            enterprise_discount_cents: 0,
        };
    }

    // Base fee
    line_items.push(LineItem {
        description: "Managed Gateway base fee".into(),
        quantity: 1,
        unit_cost_cents: MANAGED_GATEWAY_BASE_FEE_CENTS,
        subtotal_cents: MANAGED_GATEWAY_BASE_FEE_CENTS,
    });
    total += MANAGED_GATEWAY_BASE_FEE_CENTS;

    // Relay messages
    if usage.relay_messages > 0 {
        let subtotal = usage.relay_messages * RELAY_MESSAGE_COST_CENTS;
        line_items.push(LineItem {
            description: "Relay messages".into(),
            quantity: usage.relay_messages,
            unit_cost_cents: RELAY_MESSAGE_COST_CENTS,
            subtotal_cents: subtotal,
        });
        total += subtotal;
    }

    // RWA verifications
    if usage.rwa_verifications > 0 {
        let subtotal = usage.rwa_verifications * RWA_VERIFICATION_COST_CENTS;
        line_items.push(LineItem {
            description: "RWA verifications".into(),
            quantity: usage.rwa_verifications,
            unit_cost_cents: RWA_VERIFICATION_COST_CENTS,
            subtotal_cents: subtotal,
        });
        total += subtotal;
    }

    // Settlement operations
    if usage.settlement_ops > 0 {
        let subtotal = usage.settlement_ops * SETTLEMENT_OP_COST_CENTS;
        line_items.push(LineItem {
            description: "Settlement operations".into(),
            quantity: usage.settlement_ops,
            unit_cost_cents: SETTLEMENT_OP_COST_CENTS,
            subtotal_cents: subtotal,
        });
        total += subtotal;
    }

    // Enterprise volume discount: applies to the relay messages above the
    // threshold, never to the whole bill. A threshold-based discount on the whole
    // subtotal bills a tenant less for using more, so the marginal message at the
    // threshold carried a negative price (gateway #1469).
    let relay_above_threshold = usage
        .relay_messages
        .saturating_sub(ENTERPRISE_RELAY_THRESHOLD);
    let discount_cents = relay_above_threshold
        .saturating_mul(RELAY_MESSAGE_COST_CENTS)
        .saturating_mul(ENTERPRISE_DISCOUNT_BPS)
        / 10_000;
    total = total.saturating_sub(discount_cents);

    MrrReport {
        period,
        usage: usage.clone(),
        total_cost_cents: total,
        line_items,
        enterprise_discount_applied: discount_cents > 0,
        enterprise_discount_cents: discount_cents,
    }
}

/// Metered usage in USD cents, base fee excluded, from the canonical rate card.
///
/// The enterprise discount applies only to relay messages above
/// `ENTERPRISE_RELAY_THRESHOLD`, so the bill never falls when usage rises.
/// RWA verifications and settlement operations keep their list rate: the
/// threshold is expressed in relay messages, so only relay volume is tiered.
pub fn metered_cost_cents(relay_messages: u64, rwa_verifications: u64, settlement_ops: u64) -> u64 {
    let relay_gross = relay_messages.saturating_mul(RELAY_MESSAGE_COST_CENTS);
    let relay_above_threshold = relay_messages.saturating_sub(ENTERPRISE_RELAY_THRESHOLD);
    let relay_discount = relay_above_threshold
        .saturating_mul(RELAY_MESSAGE_COST_CENTS)
        .saturating_mul(ENTERPRISE_DISCOUNT_BPS)
        / 10_000;
    relay_gross
        .saturating_sub(relay_discount)
        .saturating_add(rwa_verifications.saturating_mul(RWA_VERIFICATION_COST_CENTS))
        .saturating_add(settlement_ops.saturating_mul(SETTLEMENT_OP_COST_CENTS))
}

/// Converts USD cents to a human-readable dollar string.
pub fn format_usd(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

#[cfg(test)]
mod shared_catalog_conformance {
    use super::*;

    #[test]
    fn transitive_sdk_retains_provider_policy_hardening() {
        use lib_conxian_core::sdk::conxius_enclave_sdk::enclave::attestation::{
            HardwareProviderType, ATTESTATION_POLICY_DIGEST_VERSION,
        };
        assert_eq!(ATTESTATION_POLICY_DIGEST_VERSION, 2);
        for alias in ["TDX", "KEYMINT", "SEV", "HSM"] {
            assert!(HardwareProviderType::from_str_token(alias).is_none());
        }
    }

    #[test]
    fn legacy_calculation_preserves_golden_totals_across_the_volume_boundary() {
        for (deployment, relay_messages, rwa_verifications, settlement_ops, expected) in [
            (GatewayDeployment::SelfHosted, 100_000, 1_000, 500, 0),
            (GatewayDeployment::Managed, 0, 0, 0, 20_000),
            (GatewayDeployment::Managed, 99_999, 0, 0, 119_999),
            // At the threshold the tier is reached but nothing is discounted,
            // so the bill is continuous (gateway #1469).
            (GatewayDeployment::Managed, 100_000, 0, 0, 120_000),
            (GatewayDeployment::Managed, 100_000, 1_000, 500, 130_000),
            // Above it, 20% comes off the 50,000 marginal messages only.
            (GatewayDeployment::Managed, 150_000, 0, 0, 160_000),
        ] {
            let period = BillingPeriod {
                start_unix: 0,
                end_unix: BILLING_PERIOD_SECONDS,
                deployment,
            };
            let usage = UsageMetrics {
                relay_messages,
                rwa_verifications,
                settlement_ops,
                ..UsageMetrics::default()
            };
            assert_eq!(compute_mrr(period, &usage).total_cost_cents, expected);
        }
    }

    #[test]
    fn compiled_catalog_retains_units_and_does_not_grant_nexus_entitlement() {
        let catalog = billing_catalog();
        assert_eq!(catalog.gateway.unit, "usd_cents");
        assert_eq!(catalog.nexus.upgrade_unit, "satoshis");
        assert_eq!(catalog.cross_product_entitlement, "unavailable");
        assert!(!catalog.confers_entitlement);
        assert_eq!(catalog.gateway.managed_base, MANAGED_GATEWAY_BASE_FEE_CENTS);
        assert_eq!(catalog.gateway.relay, RELAY_MESSAGE_COST_CENTS);
        assert_eq!(
            catalog.gateway.rwa_verification,
            RWA_VERIFICATION_COST_CENTS
        );
        assert_eq!(
            catalog.gateway.settlement_operation,
            SETTLEMENT_OP_COST_CENTS
        );
        assert_eq!(catalog.gateway.period_seconds, BILLING_PERIOD_SECONDS);
    }
}

// ---- Tests ----

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_hosted_is_zero_cost() {
        let usage = UsageMetrics {
            relay_messages: 1_000_000,
            rwa_verifications: 10_000,
            settlement_ops: 5_000,
            ..Default::default()
        };
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::SelfHosted,
        };
        let report = compute_mrr(period, &usage);
        assert_eq!(report.total_cost_cents, 0);
        assert!(report.line_items.is_empty());
    }

    #[test]
    fn managed_base_fee() {
        let usage = UsageMetrics::new();
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::Managed,
        };
        let report = compute_mrr(period, &usage);
        assert_eq!(report.total_cost_cents, MANAGED_GATEWAY_BASE_FEE_CENTS);
        assert_eq!(report.line_items.len(), 1);
    }

    #[test]
    fn managed_per_operation_costs() {
        let usage = UsageMetrics {
            relay_messages: 1_000,
            rwa_verifications: 100,
            settlement_ops: 50,
            ..Default::default()
        };
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::Managed,
        };
        let report = compute_mrr(period, &usage);
        let expected = MANAGED_GATEWAY_BASE_FEE_CENTS
            + 1_000 * RELAY_MESSAGE_COST_CENTS
            + 100 * RWA_VERIFICATION_COST_CENTS
            + 50 * SETTLEMENT_OP_COST_CENTS;
        assert_eq!(report.total_cost_cents, expected);
    }

    #[test]
    fn enterprise_volume_discount() {
        let usage = UsageMetrics {
            relay_messages: ENTERPRISE_RELAY_THRESHOLD,
            ..Default::default()
        };
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::Managed,
        };
        let report = compute_mrr(period, &usage);
        // Reaching the threshold earns the tier but discounts nothing yet: the
        // discount applies to the messages above it, so the bill is continuous.
        assert!(!report.enterprise_discount_applied);
        assert_eq!(report.enterprise_discount_cents, 0);
        let expected =
            MANAGED_GATEWAY_BASE_FEE_CENTS + ENTERPRISE_RELAY_THRESHOLD * RELAY_MESSAGE_COST_CENTS;
        assert_eq!(report.total_cost_cents, expected);
    }

    #[test]
    fn enterprise_discount_applies_only_to_messages_above_the_threshold() {
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::Managed,
        };
        let above = 50_000;
        let usage = UsageMetrics {
            relay_messages: ENTERPRISE_RELAY_THRESHOLD + above,
            ..Default::default()
        };
        let report = compute_mrr(period, &usage);
        assert!(report.enterprise_discount_applied);
        let expected_discount = above * RELAY_MESSAGE_COST_CENTS * ENTERPRISE_DISCOUNT_BPS / 10_000;
        assert_eq!(report.enterprise_discount_cents, expected_discount);
        let expected = MANAGED_GATEWAY_BASE_FEE_CENTS
            + (ENTERPRISE_RELAY_THRESHOLD + above) * RELAY_MESSAGE_COST_CENTS
            - expected_discount;
        assert_eq!(report.total_cost_cents, expected);
    }

    #[test]
    fn a_rising_bill_is_never_reduced_by_more_usage() {
        let period = BillingPeriod {
            start_unix: 0,
            end_unix: BILLING_PERIOD_SECONDS,
            deployment: GatewayDeployment::Managed,
        };
        let mut previous = 0;
        for relay in [
            0,
            1,
            ENTERPRISE_RELAY_THRESHOLD - 1,
            ENTERPRISE_RELAY_THRESHOLD,
            ENTERPRISE_RELAY_THRESHOLD + 1,
            ENTERPRISE_RELAY_THRESHOLD + 5,
            ENTERPRISE_RELAY_THRESHOLD + 100_000,
        ] {
            let usage = UsageMetrics {
                relay_messages: relay,
                rwa_verifications: 1_000,
                settlement_ops: 1_000,
                ..Default::default()
            };
            let total = compute_mrr(period.clone(), &usage).total_cost_cents;
            assert!(total >= previous, "relay {relay}: {total} < {previous}");
            previous = total;
        }
    }

    #[test]
    fn format_usd_output() {
        assert_eq!(format_usd(0), "$0.00");
        assert_eq!(format_usd(1), "$0.01");
        assert_eq!(format_usd(100), "$1.00");
        assert_eq!(format_usd(20000), "$200.00");
        assert_eq!(format_usd(123456789), "$1234567.89");
    }

    #[test]
    fn usage_accumulation() {
        let mut base = UsageMetrics::new();
        let add = UsageMetrics {
            relay_messages: 10,
            rwa_verifications: 5,
            settlement_ops: 2,
            bitcoin_blocks_observed: 100,
            stacks_blocks_observed: 50,
            ntt_volume_sats: 1_000_000,
        };
        base.accumulate(&add);
        base.accumulate(&add);
        assert_eq!(base.relay_messages, 20);
        assert_eq!(base.rwa_verifications, 10);
        assert_eq!(base.settlement_ops, 4);
        assert_eq!(base.bitcoin_blocks_observed, 200);
        assert_eq!(base.stacks_blocks_observed, 100);
        assert_eq!(base.ntt_volume_sats, 2_000_000);
    }

    #[test]
    fn billing_period_current() {
        let period = BillingPeriod::current(GatewayDeployment::Managed);
        assert_eq!(
            period.duration(),
            Duration::from_secs(BILLING_PERIOD_SECONDS)
        );
        assert!(period.start_unix > 0);
        assert!(period.end_unix > period.start_unix);
    }

    #[test]
    fn gateway_deployment_from_env() {
        // Default is self-hosted when env var not set
        std::env::remove_var("GATEWAY_DEPLOYMENT_MODEL");
        assert_eq!(GatewayDeployment::from_env(), GatewayDeployment::SelfHosted);
    }
}
