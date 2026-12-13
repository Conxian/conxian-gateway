//! Property tests for the metered-usage arithmetic (ADR-009 rate card).
//!
//! The generator is a deterministic xorshift so the suite stays dependency-free
//! and reproducible; the properties, not the sample, are the subject.
//!
//! These are offline obligations about pure functions. They say nothing about
//! whether a charge was collected — that needs a settled provider transaction.

use conxian_api::metered_invoice::{metered_cost_cents, price_usage, usd_cents_to_zar_cents};
use lib_conxian_core::billing::gateway::{
    ENTERPRISE_DISCOUNT_BPS, ENTERPRISE_RELAY_THRESHOLD, RELAY_MESSAGE_COST_CENTS,
    RWA_VERIFICATION_COST_CENTS, SETTLEMENT_OP_COST_CENTS,
};

/// xorshift64* — enough spread for a property sweep, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next() % bound
        }
    }
}

fn exact_subtotal(relay: u64, rwa: u64, settlement: u64) -> u64 {
    relay * RELAY_MESSAGE_COST_CENTS
        + rwa * RWA_VERIFICATION_COST_CENTS
        + settlement * SETTLEMENT_OP_COST_CENTS
}

/// Independent statement of the rate card: the discount covers the relay
/// messages above the threshold only, so the marginal message is never free.
fn expected_metered_cost(relay: u64, rwa: u64, settlement: u64) -> u64 {
    let above = relay.saturating_sub(ENTERPRISE_RELAY_THRESHOLD);
    let discount = above * RELAY_MESSAGE_COST_CENTS * ENTERPRISE_DISCOUNT_BPS / 10_000;
    exact_subtotal(relay, rwa, settlement) - discount
}

#[test]
fn zero_usage_costs_nothing() {
    assert_eq!(metered_cost_cents(0, 0, 0), 0);
    assert_eq!(usd_cents_to_zar_cents(0, 17.367), 0);
    let amount = price_usage(0, 0, 0, 17.367);
    assert_eq!(amount.usd_cents, 0);
    assert_eq!(amount.zar_cents, 0);
}

#[test]
fn cost_is_exactly_the_rate_card_below_the_enterprise_threshold() {
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    for _ in 0..5_000 {
        let relay = rng.below(ENTERPRISE_RELAY_THRESHOLD);
        let rwa = rng.below(50_000);
        let settlement = rng.below(50_000);
        assert_eq!(
            metered_cost_cents(relay, rwa, settlement),
            exact_subtotal(relay, rwa, settlement),
            "relay={relay} rwa={rwa} settlement={settlement}"
        );
    }
}

#[test]
fn cost_is_monotonic_in_every_counter_across_the_threshold() {
    let mut rng = Rng(0x5EED_1234_ABCD_0002);
    for _ in 0..5_000 {
        let relay = rng.below(3 * ENTERPRISE_RELAY_THRESHOLD);
        let rwa = rng.below(20_000);
        let settlement = rng.below(20_000);
        let base = metered_cost_cents(relay, rwa, settlement);
        assert!(
            metered_cost_cents(relay + 1, rwa, settlement) >= base,
            "relay={relay} rwa={rwa} settlement={settlement}"
        );
        assert!(metered_cost_cents(relay, rwa + 1, settlement) >= base);
        assert!(metered_cost_cents(relay, rwa, settlement + 1) >= base);
    }
}

#[test]
fn cost_matches_the_marginal_tier_oracle() {
    let mut rng = Rng(0x5EED_1234_ABCD_0008);
    for _ in 0..5_000 {
        let relay = rng.below(3 * ENTERPRISE_RELAY_THRESHOLD);
        let rwa = rng.below(50_000);
        let settlement = rng.below(50_000);
        assert_eq!(
            metered_cost_cents(relay, rwa, settlement),
            expected_metered_cost(relay, rwa, settlement),
            "relay={relay} rwa={rwa} settlement={settlement}"
        );
    }
}

#[test]
fn enterprise_discount_is_the_configured_share_of_the_marginal_messages() {
    let mut rng = Rng(0x5EED_1234_ABCD_0003);
    for _ in 0..2_000 {
        let above = rng.below(2_000_000);
        let relay = ENTERPRISE_RELAY_THRESHOLD + above;
        let rwa = rng.below(20_000);
        let settlement = rng.below(20_000);
        let discounted = above * RELAY_MESSAGE_COST_CENTS * ENTERPRISE_DISCOUNT_BPS / 10_000;
        assert_eq!(
            metered_cost_cents(relay, rwa, settlement),
            exact_subtotal(relay, rwa, settlement) - discounted
        );
    }
}

/// The threshold must not be a cliff.
///
/// Before gateway #1469 the discount covered the whole subtotal at the
/// threshold, so message `ENTERPRISE_RELAY_THRESHOLD` carried a negative price
/// and a tenant at 99,999 was billed more than one at 100,000. The bill is now
/// continuous at the boundary and rises by exactly one message everywhere.
#[test]
fn crossing_the_enterprise_threshold_never_lowers_the_bill() {
    let just_below = metered_cost_cents(ENTERPRISE_RELAY_THRESHOLD - 1, 0, 0);
    let at_threshold = metered_cost_cents(ENTERPRISE_RELAY_THRESHOLD, 0, 0);
    let just_above = metered_cost_cents(ENTERPRISE_RELAY_THRESHOLD + 1, 0, 0);
    assert!(at_threshold > just_below, "{at_threshold} <= {just_below}");
    assert!(just_above >= at_threshold, "{just_above} < {at_threshold}");
    assert_eq!(at_threshold - just_below, RELAY_MESSAGE_COST_CENTS);
}

#[test]
fn realistic_volumes_never_saturate() {
    // 1e9 relay messages is 10,000x the enterprise threshold and still three
    // orders of magnitude inside u64 cents.
    let relay = 1_000_000_000u64;
    assert_eq!(
        metered_cost_cents(relay, 1_000_000, 1_000_000),
        expected_metered_cost(relay, 1_000_000, 1_000_000)
    );
}

#[test]
fn zar_conversion_is_the_identity_at_parity() {
    let mut rng = Rng(0x5EED_1234_ABCD_0004);
    for _ in 0..2_000 {
        let usd = rng.below(100_000_000);
        assert_eq!(usd_cents_to_zar_cents(usd, 1.0), usd);
    }
}

#[test]
fn zar_conversion_rounds_to_the_nearest_cent() {
    let rate = 17.367_f64;
    let mut rng = Rng(0x5EED_1234_ABCD_0005);
    for _ in 0..5_000 {
        let usd = rng.below(100_000_000);
        let zar = usd_cents_to_zar_cents(usd, rate) as f64;
        let exact = usd as f64 * rate;
        assert!(
            (zar - exact).abs() <= 0.5 + 1e-6,
            "usd={usd} zar={zar} exact={exact}"
        );
    }
}

#[test]
fn zar_conversion_is_monotonic_and_never_negative() {
    let rate = 17.367_f64;
    let mut rng = Rng(0x5EED_1234_ABCD_0006);
    let mut values: Vec<u64> = (0..2_000).map(|_| rng.below(100_000_000)).collect();
    values.sort_unstable();

    let mut previous_zar = 0u64;
    for usd in values {
        let zar = usd_cents_to_zar_cents(usd, rate);
        assert!(
            zar >= previous_zar,
            "usd={usd} zar={zar} prev={previous_zar}"
        );
        previous_zar = zar;
    }
    assert_eq!(usd_cents_to_zar_cents(1_000, 0.0), 0);
}

#[test]
fn price_usage_is_pure_and_composes_the_two_steps() {
    let mut rng = Rng(0x5EED_1234_ABCD_0007);
    for _ in 0..2_000 {
        let relay = rng.below(3 * ENTERPRISE_RELAY_THRESHOLD);
        let rwa = rng.below(20_000);
        let settlement = rng.below(20_000);
        let rate = 10.0 + (rng.below(1_000) as f64) / 100.0;

        let first = price_usage(relay, rwa, settlement, rate);
        let second = price_usage(relay, rwa, settlement, rate);
        assert_eq!(first, second);
        assert_eq!(first.usd_cents, metered_cost_cents(relay, rwa, settlement));
        assert_eq!(
            first.zar_cents,
            usd_cents_to_zar_cents(first.usd_cents, rate)
        );
        assert_eq!(first.relay_messages, relay);
        assert_eq!(first.rwa_verifications, rwa);
        assert_eq!(first.settlement_ops, settlement);
    }
}
