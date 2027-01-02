//! Lightning-backed managed-gateway subscription billing (Gateway #507).
//!
//! The managed gateway's missing "money in" link: today `tenant.rs` expects
//! `cxn_agent_` keys "minted by the Merchant-of-Record billing webhook", but that
//! webhook was never implemented. This module is the turnkey core:
//!
//! ```text
//! subscribe  -> create Lightning invoice (fail-closed)
//! verify     -> check settlement (fail-closed) -> mint cxn_agent_ key + Fusion JWT
//! ```
//!
//! Settlement is verified against an operator-owned invoice-check URL
//! (`LIGHTNING_INVOICE_CHECK_URL`), mirroring the Nexus #400 remediation. Without
//! a real backend, verification REJECTS — it never trusts an invoice id alone.
//!
//! Key minting and JWT issuance are injected as traits so the orchestration is
//! unit-testable; the gateway adapts `TenantKeyRegistry` (key mint) and `FusionJwt`
//! (token issue) behind those traits at wiring time.

use crate::billing_state::{BillingStateStore, InMemoryBillingState, RateLock};
use crate::credit_ledger::{credit_expiry_seconds, CreditLedger, CustomerType, PrepayQuote, Term};
use crate::tenant::TenantContext;
use axum::extract::Extension;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_INVOICE_EXPIRY_SECONDS: u64 = 3600;
pub const DEFAULT_PERIOD_SECONDS: u64 = 30 * 24 * 3600;
/// Legacy 12-month commercial expiry. Purchased credits now use the CPA s63
/// floor through `credit_ledger::credit_expiry_seconds`; this constant remains
/// for the counsel-gated commercial exemption only.
pub const CREDIT_EXPIRY_SECONDS: u64 = 365 * 24 * 3600;

/// Sats-denominated floors for each plan. These mirror the canonicalised sats
/// prices in `lib-conxian-core/src/billing.rs`; when a USD target and a declared
/// reference are configured, `/billing/quote` derives the charged sats from the
/// target and that quote is authoritative (the constants stay unchanged).
pub const PLAN_STARTER_AMOUNT_SATS: u64 = 0;
pub const PLAN_INDIE_AMOUNT_SATS: u64 = 37_700; // legacy floor; USD quote is authoritative
pub const PLAN_BUSINESS_AMOUNT_SATS: u64 = 128_000; // legacy floor; USD quote is authoritative
pub const PLAN_PRO_AMOUNT_SATS: u64 = 100_000; // legacy alias -> Business
pub const PLAN_MANAGED_AMOUNT_SATS: u64 = 222_222; // legacy floor; USD quote is authoritative
pub const PLAN_ENTERPRISE_AMOUNT_SATS: u64 = 1_000_000;

/// Declared USD targets per plan, in cents. Every plan carries one, because a
/// plan with no target falls back to its sats floor and that number is a stale
/// fiat price by the time anyone reads it (ADR-016 §4).
pub const PLAN_STARTER_USD_CENTS: Option<u64> = Some(1_900);
pub const PLAN_INDIE_USD_CENTS: Option<u64> = Some(9_900);
pub const PLAN_MANAGED_USD_CENTS: Option<u64> = Some(20_000);
pub const PLAN_BUSINESS_USD_CENTS: Option<u64> = Some(29_900);
/// The enterprise floor, not a list price. It is the published bottom of the
/// tokenization band (EUR 3,000-5,000/month normalised at 1.0561 USD/EUR) and
/// the rung is sold as a 12-month corridor programme, not a monthly seat.
pub const PLAN_ENTERPRISE_USD_CENTS: Option<u64> = Some(300_000);

/// A subscription plan. `amount_sats` is the canonical sats floor. When the plan
/// has a USD target and a reference is configured, the quote derives sats from
/// the target and the quote is authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionPlan {
    pub id: &'static str,
    pub amount_sats: u64,
    pub tier: &'static str,
    pub usd_cents: Option<u64>,
}

pub const PLAN_PRO: SubscriptionPlan = SubscriptionPlan {
    id: "pro",
    amount_sats: PLAN_PRO_AMOUNT_SATS,
    tier: "pro",
    usd_cents: PLAN_BUSINESS_USD_CENTS,
};
pub const PLAN_ENTERPRISE: SubscriptionPlan = SubscriptionPlan {
    id: "enterprise",
    amount_sats: PLAN_ENTERPRISE_AMOUNT_SATS,
    tier: "enterprise",
    usd_cents: PLAN_ENTERPRISE_USD_CENTS,
};

pub const PLAN_STARTER: SubscriptionPlan = SubscriptionPlan {
    id: "starter",
    amount_sats: PLAN_STARTER_AMOUNT_SATS,
    tier: "starter",
    usd_cents: PLAN_STARTER_USD_CENTS,
};
pub const PLAN_INDIE: SubscriptionPlan = SubscriptionPlan {
    id: "indie",
    amount_sats: PLAN_INDIE_AMOUNT_SATS,
    tier: "indie",
    usd_cents: PLAN_INDIE_USD_CENTS,
};
pub const PLAN_BUSINESS: SubscriptionPlan = SubscriptionPlan {
    id: "business",
    amount_sats: PLAN_BUSINESS_AMOUNT_SATS,
    tier: "business",
    usd_cents: PLAN_BUSINESS_USD_CENTS,
};
/// The metered mid rung the price book calls `managed_base`. It existed in the
/// book and on the site while `plan_by_id` answered `None` for it, so a tenant
/// on that tier had nothing to quote.
pub const PLAN_MANAGED: SubscriptionPlan = SubscriptionPlan {
    id: "managed",
    amount_sats: PLAN_MANAGED_AMOUNT_SATS,
    tier: "managed",
    usd_cents: PLAN_MANAGED_USD_CENTS,
};

pub fn plan_by_id(id: &str) -> Option<SubscriptionPlan> {
    match id {
        "starter" => Some(PLAN_STARTER),
        "indie" => Some(PLAN_INDIE),
        "managed" => Some(PLAN_MANAGED),
        "managed_base" => Some(PLAN_MANAGED), // price-book name for the same rung
        "business" => Some(PLAN_BUSINESS),
        "pro" => Some(PLAN_PRO), // legacy alias
        "enterprise" => Some(PLAN_ENTERPRISE),
        _ => None,
    }
}

/// Default volatility buffer applied on top of the declared USD target.
pub const DEFAULT_PRICE_BUFFER_BPS: u64 = 300;
/// How long a quote and its rate lock remain valid.
pub const QUOTE_TTL_SECONDS: u64 = 900;

/// How sats are derived for plans that carry a USD target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PricingMode {
    /// Use the canonical sats floor (tests and explicit opt-out).
    Legacy,
    /// Derive sats from the USD target at the declared reference plus buffer.
    Usd {
        reference_cents_per_btc: u64,
        buffer_bps: u64,
    },
    /// A USD target exists but no reference is configured: fail closed.
    Unavailable,
    /// A reference exists but is older than the declared maximum age. Fail
    /// closed: a stale rate silently misprices every USD-priced plan, and the
    /// 300 bps buffer does not absorb a 30% move.
    Stale {
        reference_cents_per_btc: u64,
        age_hours: u64,
        max_age_hours: u64,
    },
}

impl PricingMode {
    /// Read `BILLING_PRICING_MODE`, `BILLING_BTC_USD_REFERENCE` (USD per BTC,
    /// decimals allowed) and `BILLING_PRICE_BUFFER_BPS` (default 300).
    ///
    /// `BILLING_PRICING_MODE=sats` prices every plan at its own `amount_sats` and
    /// never consults a BTC/USD rate. That is the correct mode for a
    /// sats-denominated deployment, where the plan's sats amount *is* the price
    /// and anchoring it to fiat would reintroduce the dependency the mode exists
    /// to avoid. Otherwise a missing or invalid reference yields `Unavailable`,
    /// never a guessed rate.
    pub fn from_env() -> Self {
        let buffer_bps = std::env::var("BILLING_PRICE_BUFFER_BPS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_PRICE_BUFFER_BPS);
        Self::resolve_at(
            std::env::var("BILLING_PRICING_MODE").ok().as_deref(),
            std::env::var("BILLING_BTC_USD_REFERENCE").ok().as_deref(),
            buffer_bps,
            reference_age_hours(),
            max_reference_age_hours(),
        )
    }

    /// Pure resolver behind [`Self::from_env`] for callers that do not track
    /// reference age. `None` age is treated as undated-but-usable, matching
    /// [`reference_age_hours`] returning `None` for an undated reference.
    pub fn resolve(mode: Option<&str>, btc_usd_reference: Option<&str>, buffer_bps: u64) -> Self {
        Self::resolve_at(
            mode,
            btc_usd_reference,
            buffer_bps,
            None,
            DEFAULT_REFERENCE_MAX_AGE_HOURS,
        )
    }

    /// Full precedence, so both rules stay testable without the environment:
    /// an explicit `sats` mode wins and never consults a rate; a missing or
    /// unparseable reference fails closed; a dated reference older than the
    /// maximum age is `Stale` rather than silently mispricing.
    pub fn resolve_at(
        mode: Option<&str>,
        btc_usd_reference: Option<&str>,
        buffer_bps: u64,
        age_hours: Option<u64>,
        max_age_hours: u64,
    ) -> Self {
        if mode
            .map(|m| m.trim().eq_ignore_ascii_case("sats"))
            .unwrap_or(false)
        {
            return Self::Legacy;
        }
        match btc_usd_reference.and_then(parse_usd_per_btc_cents) {
            Some(reference_cents_per_btc) => resolve_pricing(
                reference_cents_per_btc,
                buffer_bps,
                age_hours,
                max_age_hours,
            ),
            None => Self::Unavailable,
        }
    }
}

/// Decide the pricing mode from an explicit reference, buffer and age. Split out
/// from [`PricingMode::from_env`] so the freshness rule is testable without
/// mutating process-wide environment variables.
pub fn resolve_pricing(
    reference_cents_per_btc: u64,
    buffer_bps: u64,
    age_hours: Option<u64>,
    max_age_hours: u64,
) -> PricingMode {
    match age_hours {
        Some(age_hours) if age_hours > max_age_hours => PricingMode::Stale {
            reference_cents_per_btc,
            age_hours,
            max_age_hours,
        },
        _ => PricingMode::Usd {
            reference_cents_per_btc,
            buffer_bps,
        },
    }
}

/// Maximum age of a declared BTC/USD reference before quoting is refused.
pub const DEFAULT_REFERENCE_MAX_AGE_HOURS: u64 = 24;

/// `BILLING_REFERENCE_MAX_AGE_HOURS`, defaulting to 24.
pub fn max_reference_age_hours() -> u64 {
    std::env::var("BILLING_REFERENCE_MAX_AGE_HOURS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|hours| *hours > 0)
        .unwrap_or(DEFAULT_REFERENCE_MAX_AGE_HOURS)
}

/// Age of `BILLING_BTC_USD_REFERENCE_AS_OF` in whole hours, when it is set and
/// parseable as `YYYY-MM-DD`. `None` means the reference is undated: it is
/// usable, but its freshness cannot be checked and readiness reports it as such.
pub fn reference_age_hours() -> Option<u64> {
    let raw = std::env::var("BILLING_BTC_USD_REFERENCE_AS_OF").ok()?;
    let as_of = chrono::NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").ok()?;
    let declared = as_of.and_hms_opt(0, 0, 0)?;
    let now = chrono::Utc::now().naive_utc();
    let hours = (now - declared).num_hours();
    Some(hours.max(0) as u64)
}

/// Parse a USD-per-BTC string ("45914", "45914.00", "$45,914.00") to cents.
pub fn parse_usd_per_btc_cents(raw: &str) -> Option<u64> {
    let cleaned = raw.trim().trim_start_matches('$').replace(',', "");
    if cleaned.is_empty() {
        return None;
    }
    let (whole, frac) = match cleaned.split_once('.') {
        Some((w, f)) => (w, f),
        None => (cleaned.as_str(), ""),
    };
    let whole: u64 = whole.parse().ok()?;
    let mut frac_digits: String = frac.chars().take(2).collect();
    while frac_digits.len() < 2 {
        frac_digits.push('0');
    }
    let frac: u64 = frac_digits.parse().ok()?;
    let cents = whole.checked_mul(100)?.checked_add(frac)?;
    (cents > 0).then_some(cents)
}

/// Sats for a USD target at a reference rate plus buffer, rounded up so the
/// business is never short-changed by truncation.
pub fn sats_for_usd_cents(
    usd_cents: u64,
    reference_cents_per_btc: u64,
    buffer_bps: u64,
) -> Option<u64> {
    if reference_cents_per_btc == 0 {
        return None;
    }
    let numerator = (usd_cents as u128)
        .checked_mul(10_000u128.checked_add(buffer_bps as u128)?)?
        .checked_mul(100_000_000u128)?;
    let denominator = (reference_cents_per_btc as u128).checked_mul(10_000u128)?;
    let sats = numerator.checked_add(denominator - 1)? / denominator;
    u64::try_from(sats).ok()
}

/// A Lightning invoice returned by the invoice backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub invoice_id: String,
    pub payment_request: String,
    pub amount_sats: u64,
    pub expires_at: u64,
}

/// The result of a verified settlement: a minted key + JWT + tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionActivation {
    pub api_key: String,
    pub jwt: String,
    pub tier: String,
    pub expires_at: u64,
}

/// A subscription invoice enriched with the commitment quote (term, months,
/// credits). Carries the prepay amount so the invoice is for the full term.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeInvoice {
    pub invoice_id: String,
    pub payment_request: String,
    pub amount_sats: u64,
    pub expires_at: u64,
    pub term: String,
    pub service_months: u16,
    pub paid_months: u16,
    pub total_credit_sats: u64,
    pub bonus_ratio_bps: u64,
}

/// Read-only quote for a plan + term, returned by `/billing/quote`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteResponse {
    pub plan: String,
    pub monthly_sats: u64,
    pub term: String,
    pub service_months: u16,
    pub paid_months: u16,
    pub prepay_sats: u64,
    pub total_credit_sats: u64,
    pub bonus_ratio_bps: u64,
    /// USD target for the plan in cents (0 when the plan has no fixed USD price).
    pub monthly_usd_cents: u64,
    /// Declared reference rate in USD cents per BTC (0 when unconfigured).
    pub fx_rate_usd_per_btc: u64,
    /// Unix seconds after which this quote and its rate lock are void.
    pub quote_expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalanceResponse {
    pub tenant_id: String,
    pub balance_sats: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BillingError {
    NoInvoiceCreateUrl,
    NoInvoiceCheckUrl,
    BackendHttp(u16),
    BackendUnreachable(String),
    MissingSettledIndicator,
    NotSettled,
    AmountMismatch {
        expected: u64,
        got: u64,
    },
    UnknownPlan(String),
    Quote(String),
    InvoiceExpired,
    ActivationUnavailable,
    QuoteExpired,
    AlreadyActivated,
    BillingState(String),
    KeyMint(String),
    StrikeNotConfigured,
    InvalidInvoice(String),
    PricingUnavailable,
    /// The declared BTC/USD reference is older than the maximum age. Quoting is
    /// refused rather than sold at a stale rate.
    PricingStale {
        age_hours: u64,
        max_age_hours: u64,
    },
}

impl fmt::Display for BillingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoInvoiceCreateUrl => {
                write!(f, "invoice create URL not configured (fail-closed)")
            }
            Self::NoInvoiceCheckUrl => write!(f, "invoice check URL not configured (fail-closed)"),
            Self::BackendHttp(status) => write!(f, "Lightning backend returned HTTP {status}"),
            Self::BackendUnreachable(detail) => {
                write!(f, "Lightning backend unreachable: {detail}")
            }
            Self::MissingSettledIndicator => {
                write!(
                    f,
                    "invoice-check response lacks an explicit settled indicator (fail-closed)"
                )
            }
            Self::NotSettled => write!(f, "Lightning invoice not settled"),
            Self::AmountMismatch { expected, got } => {
                write!(
                    f,
                    "settled amount mismatch: expected {expected} sat, got {got} sat"
                )
            }
            Self::UnknownPlan(id) => write!(f, "unknown subscription plan: {id}"),
            Self::Quote(detail) => write!(f, "credit quote failed: {detail}"),
            Self::InvoiceExpired => write!(f, "invoice expired"),
            Self::ActivationUnavailable => write!(f, "subscription activation unavailable"),
            Self::QuoteExpired => write!(f, "subscription quote expired; request a new invoice"),
            Self::AlreadyActivated => {
                write!(
                    f,
                    "invoice already activated; refusing a second credit grant"
                )
            }
            Self::BillingState(detail) => write!(f, "billing state store unavailable: {detail}"),
            Self::KeyMint(detail) => write!(f, "key minting failed: {detail}"),
            Self::StrikeNotConfigured => {
                write!(f, "Strike invoice backend not configured (fail-closed)")
            }
            Self::InvalidInvoice(detail) => {
                write!(f, "invoice backend returned an unusable invoice: {detail}")
            }
            Self::PricingUnavailable => write!(
                f,
                "billing USD reference not configured (set BILLING_BTC_USD_REFERENCE); fail-closed"
            ),
            Self::PricingStale {
                age_hours,
                max_age_hours,
            } => write!(
                f,
                "billing USD reference is {age_hours}h old (max {max_age_hours}h); refresh \
                 BILLING_BTC_USD_REFERENCE and BILLING_BTC_USD_REFERENCE_AS_OF, or quoting \
                 stays fail-closed"
            ),
        }
    }
}

impl std::error::Error for BillingError {}

/// Parses a term label into a `credit_ledger::Term`. Unknown/empty defaults to
/// monthly so an unlabelled subscribe remains valid.
pub fn parse_term(label: Option<&str>) -> Result<Term, String> {
    match label.unwrap_or("monthly") {
        "monthly" => Ok(Term::Monthly),
        "founding" | "founding-6m" | "6m" => Ok(Term::Founding),
        "annual" | "yearly" | "12m" => Ok(Term::Annual),
        "bulk2" | "bulk-2y" | "2y" => Ok(Term::Bulk { years: 2 }),
        "bulk3" | "bulk-3y" | "3y" => Ok(Term::Bulk { years: 3 }),
        other => Err(format!("unknown term: {other}")),
    }
}

/// Persists tenant credit balances. Injected so the orchestration is testable
/// without a database; the gateway adapts this to a durable store later.
pub trait CreditStore: Send + Sync {
    fn grant(
        &self,
        tenant_id: &str,
        quote: &PrepayQuote,
        expires_at: u64,
        customer_type: CustomerType,
    ) -> Result<(), String>;
    /// Draws credits for a per-call charge, returning the remaining balance.
    /// Fails closed when the tenant has no ledger or insufficient credit.
    fn draw(&self, tenant_id: &str, amount_sats: u64, now: u64) -> Result<u64, String>;
    fn balance(&self, tenant_id: &str) -> u64;
    /// Grants relay credits directly (no commitment quote), used when a
    /// contributor redeems Genesis Credits for metered relay capacity. The
    /// `idempotency_key` makes the grant a no-op on a replay, so an outbox retry
    /// after a crash between the durable debit and the grant cannot double-grant.
    /// Defaults to fail-closed so a store that does not support it cannot
    /// silently mint unmetered credit.
    fn grant_relay_credits(
        &self,
        _tenant_id: &str,
        _amount_sats: u64,
        _idempotency_key: &str,
    ) -> Result<u64, String> {
        Err("credit store does not support direct relay-credit grant".to_string())
    }
}

/// Forwards every [`CreditStore`] method through an `Arc`, so a single store
/// instance can be shared by the billing lane and the Genesis Credits
/// redemption sink without duplicating state.
impl<T: CreditStore + ?Sized> CreditStore for std::sync::Arc<T> {
    fn grant(
        &self,
        tenant_id: &str,
        quote: &PrepayQuote,
        expires_at: u64,
        customer_type: CustomerType,
    ) -> Result<(), String> {
        (**self).grant(tenant_id, quote, expires_at, customer_type)
    }
    fn draw(&self, tenant_id: &str, amount_sats: u64, now: u64) -> Result<u64, String> {
        (**self).draw(tenant_id, amount_sats, now)
    }
    fn balance(&self, tenant_id: &str) -> u64 {
        (**self).balance(tenant_id)
    }
    fn grant_relay_credits(
        &self,
        tenant_id: &str,
        amount_sats: u64,
        idempotency_key: &str,
    ) -> Result<u64, String> {
        (**self).grant_relay_credits(tenant_id, amount_sats, idempotency_key)
    }
}

/// In-memory credit store (single process). Adequate for the first lane; swap
/// for a Neon/durable backend before horizontal scaling.
pub struct InMemoryCreditStore {
    ledgers: std::sync::Mutex<std::collections::HashMap<String, CreditLedger>>,
    /// Applied relay-credit grants, keyed by idempotency key, so an outbox
    /// retry cannot double-grant within the process.
    granted: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl InMemoryCreditStore {
    pub fn new() -> Self {
        Self {
            ledgers: std::sync::Mutex::new(std::collections::HashMap::new()),
            granted: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }
}

impl Default for InMemoryCreditStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CreditStore for InMemoryCreditStore {
    fn grant(
        &self,
        tenant_id: &str,
        quote: &PrepayQuote,
        expires_at: u64,
        customer_type: CustomerType,
    ) -> Result<(), String> {
        let mut map = self.ledgers.lock().map_err(|e| e.to_string())?;
        let ledger = map
            .entry(tenant_id.to_string())
            .or_insert_with(|| CreditLedger::new(tenant_id, 0, expires_at, customer_type));
        ledger.merge_customer_type(customer_type);
        ledger
            .grant(quote.total_credit_sats)
            .map_err(|e| e.to_string())
    }

    fn draw(&self, tenant_id: &str, amount_sats: u64, now: u64) -> Result<u64, String> {
        let mut map = self.ledgers.lock().map_err(|e| e.to_string())?;
        match map.get_mut(tenant_id) {
            Some(ledger) => ledger.draw(amount_sats, now).map_err(|e| e.to_string()),
            None => Err(format!("no credit balance for tenant {tenant_id}")),
        }
    }

    fn balance(&self, tenant_id: &str) -> u64 {
        self.ledgers
            .lock()
            .ok()
            .and_then(|m| m.get(tenant_id).map(|l| l.balance()))
            .unwrap_or(0)
    }

    fn grant_relay_credits(
        &self,
        tenant_id: &str,
        amount_sats: u64,
        idempotency_key: &str,
    ) -> Result<u64, String> {
        let mut granted = self.granted.lock().map_err(|e| e.to_string())?;
        let mut map = self.ledgers.lock().map_err(|e| e.to_string())?;
        let ledger = map
            .entry(tenant_id.to_string())
            .or_insert_with(|| CreditLedger::new(tenant_id, 0, u64::MAX, CustomerType::Consumer));
        if granted.insert(idempotency_key.to_string()) {
            ledger.grant(amount_sats).map_err(|e| e.to_string())?;
        }
        Ok(ledger.balance())
    }
}

/// Creates and checks Lightning invoices against an operator-owned backend.
#[async_trait::async_trait]
pub trait InvoiceBackend: Send + Sync {
    async fn create_invoice(
        &self,
        amount_sats: u64,
        expiry_seconds: u64,
    ) -> Result<Invoice, BillingError>;
    /// Returns `true` only when the backend confirms settlement for the amount.
    async fn check_settled(&self, invoice_id: &str, amount_sats: u64)
        -> Result<bool, BillingError>;
}

/// Mints a managed API key on activation and records its hash so the managed-auth
/// path can resolve it (gateway adapts the durable key store).
///
/// Async because the durable path persists `SHA-256(key)` to Postgres; the
/// in-memory path ignores it. The plaintext key is returned exactly once and
/// never stored.
#[async_trait::async_trait]
pub trait KeyMinter: Send + Sync {
    async fn mint(
        &self,
        tenant_id: &str,
        tier: &str,
        expires_at: u64,
    ) -> Result<String, BillingError>;
}

/// Issues a short-lived Fusion JWT on activation (gateway adapts `FusionJwt`).
pub trait TokenIssuer: Send + Sync {
    /// Configuration-only check before creating an invoice. The fixed subject
    /// is not a customer identity and never creates an entitlement.
    fn validate_plan(&self, tier: &str) -> Result<(), BillingError> {
        self.validate_activation("billing-plan-preflight", tier)
    }

    /// Check the exact identity/tier against the issuer and verifier contract
    /// before settlement lookup or credit mutations. Never return secret data.
    fn validate_activation(&self, tenant_id: &str, tier: &str) -> Result<(), BillingError>;
    fn issue(&self, tenant_id: &str, tier: &str, expires_at: u64) -> String;
}

/// Fail-closed HTTP invoice backend backed by `reqwest`. lnbits-native: the
/// create/check URLs are lnbits endpoints and the `X-Api-Key` header carries the
/// invoice key.
pub struct HttpInvoiceBackend {
    create_url: Option<String>,
    check_url: Option<String>,
    api_key: Option<String>,
    client: reqwest::Client,
}

impl HttpInvoiceBackend {
    pub fn new(
        create_url: Option<String>,
        check_url: Option<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            create_url,
            check_url,
            api_key,
            client: reqwest::Client::new(),
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::new(
            std::env::var("LIGHTNING_INVOICE_CREATE_URL").ok(),
            std::env::var("LIGHTNING_INVOICE_CHECK_URL").ok(),
            std::env::var("LIGHTNING_INVOICE_API_KEY").ok(),
        )
    }
}

fn read_amount(body: &serde_json::Value) -> Option<u64> {
    // lnbits reports `amount` in millisatoshis (real lnbits top-level; FakeWallet
    // nests it under `details`).
    for path in ["/amount", "/details/amount"] {
        if let Some(v) = body.pointer(path) {
            if let Some(n) = v.as_u64() {
                return Some(n / 1000);
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.parse::<u64>() {
                    return Some(n / 1000);
                }
            }
        }
    }
    // sats-native fallbacks (non-lnbits backends)
    for key in ["amount_sat", "value"] {
        if let Some(v) = body.get(key) {
            if let Some(n) = v.as_u64() {
                return Some(n);
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.parse::<u64>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn read_settled(body: &serde_json::Value) -> Option<bool> {
    // Explicit indicators first (lnbits FakeWallet uses top-level `paid`/`status`;
    // real lnbits uses `pending`/`preimage`).
    if let Some(b) = body.get("paid").and_then(|v| v.as_bool()) {
        return Some(b);
    }
    if let Some(b) = body.get("settled").and_then(|v| v.as_bool()) {
        return Some(b);
    }
    if let Some(b) = body.get("pending").and_then(|v| v.as_bool()) {
        return Some(!b);
    }
    if let Some(s) = body.get("status").and_then(|v| v.as_str()) {
        let s = s.to_ascii_lowercase();
        if ["paid", "settled", "succeeded", "complete", "completed"].contains(&s.as_str()) {
            return Some(true);
        }
        if [
            "open",
            "pending",
            "unpaid",
            "expired",
            "cancelled",
            "canceled",
        ]
        .contains(&s.as_str())
        {
            return Some(false);
        }
    }
    // A non-empty preimage confirms settlement (real lnbits / CLN style).
    if let Some(preimage) = body.get("preimage").and_then(|v| v.as_str()) {
        if !preimage.is_empty() {
            return Some(true);
        }
    }
    None
}

#[async_trait::async_trait]
impl InvoiceBackend for HttpInvoiceBackend {
    async fn create_invoice(
        &self,
        amount_sats: u64,
        expiry_seconds: u64,
    ) -> Result<Invoice, BillingError> {
        let url = self
            .create_url
            .as_deref()
            .ok_or(BillingError::NoInvoiceCreateUrl)?;
        let body =
            serde_json::json!({ "out": false, "amount": amount_sats, "expiry": expiry_seconds });
        let mut req = self.client.post(url).json(&body);
        if let Some(key) = self.api_key.as_deref() {
            req = req.header("X-Api-Key", key);
        }
        let res = req
            .send()
            .await
            .map_err(|e| BillingError::BackendUnreachable(e.to_string()))?;
        if !res.status().is_success() {
            return Err(BillingError::BackendHttp(res.status().as_u16()));
        }
        let v: serde_json::Value = res
            .json()
            .await
            .map_err(|e| BillingError::BackendUnreachable(e.to_string()))?;
        let invoice_id = v
            .get("payment_hash")
            .and_then(|v| v.as_str())
            .or_else(|| v.get("invoice_id").and_then(|v| v.as_str()))
            .or_else(|| v.get("id").and_then(|v| v.as_str()))
            .ok_or(BillingError::MissingSettledIndicator)?
            .to_string();
        let payment_request = v
            .get("payment_request")
            .and_then(|v| v.as_str())
            .or_else(|| v.get("bolt11").and_then(|v| v.as_str()))
            .unwrap_or_default()
            .to_string();
        let expires_at = v
            .get("expires_at")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| now_secs() + expiry_seconds);
        Ok(Invoice {
            invoice_id,
            payment_request,
            amount_sats,
            expires_at,
        })
    }

    async fn check_settled(
        &self,
        invoice_id: &str,
        amount_sats: u64,
    ) -> Result<bool, BillingError> {
        let base = self
            .check_url
            .as_deref()
            .ok_or(BillingError::NoInvoiceCheckUrl)?;
        let url = format!("{}/{}", base.trim_end_matches('/'), invoice_id);
        let mut req = self.client.get(&url);
        if let Some(key) = self.api_key.as_deref() {
            req = req.header("X-Api-Key", key);
        }
        let res = req
            .send()
            .await
            .map_err(|e| BillingError::BackendUnreachable(e.to_string()))?;
        if !res.status().is_success() {
            return Err(BillingError::BackendHttp(res.status().as_u16()));
        }
        let v: serde_json::Value = res
            .json()
            .await
            .map_err(|e| BillingError::BackendUnreachable(e.to_string()))?;
        let settled = read_settled(&v).ok_or(BillingError::MissingSettledIndicator)?;
        if !settled {
            return Ok(false);
        }
        if let Some(reported) = read_amount(&v) {
            if reported != amount_sats {
                return Err(BillingError::AmountMismatch {
                    expected: amount_sats,
                    got: reported,
                });
            }
        }
        Ok(true)
    }
}

/// Orchestrates subscribe -> verify. Backend, key mint, token issue and credit
/// store are injected so the logic is testable without a real Lightning node.
pub struct LightningSubscriptionService<B, M, T, C> {
    backend: B,
    minter: M,
    issuer: T,
    credits: C,
    pricing: PricingMode,
    /// Rate locks and the per-invoice activation guard. In-memory by default;
    /// a durable Postgres backend is installed for multi-replica hosting.
    state: std::sync::Arc<dyn BillingStateStore>,
}

impl<B, M, T, C> LightningSubscriptionService<B, M, T, C>
where
    B: InvoiceBackend,
    M: KeyMinter,
    T: TokenIssuer,
    C: CreditStore,
{
    pub fn new(backend: B, minter: M, issuer: T, credits: C) -> Self {
        Self {
            backend,
            minter,
            issuer,
            credits,
            pricing: PricingMode::Legacy,
            state: std::sync::Arc::new(InMemoryBillingState::default()),
        }
    }

    /// Install a shared/durable state store (rate locks + verify idempotency).
    pub fn with_state(mut self, state: std::sync::Arc<dyn BillingStateStore>) -> Self {
        self.state = state;
        self
    }

    /// Override how sats are derived for plans that carry a USD target.
    pub fn with_pricing(mut self, pricing: PricingMode) -> Self {
        self.pricing = pricing;
        self
    }

    fn monthly_sats(&self, plan: SubscriptionPlan) -> Result<u64, BillingError> {
        let Some(target) = plan.usd_cents else {
            return Ok(plan.amount_sats);
        };
        match self.pricing {
            PricingMode::Legacy => Ok(plan.amount_sats),
            PricingMode::Unavailable => Err(BillingError::PricingUnavailable),
            PricingMode::Stale {
                age_hours,
                max_age_hours,
                ..
            } => Err(BillingError::PricingStale {
                age_hours,
                max_age_hours,
            }),
            PricingMode::Usd {
                reference_cents_per_btc,
                buffer_bps,
            } => sats_for_usd_cents(target, reference_cents_per_btc, buffer_bps)
                .ok_or(BillingError::PricingUnavailable),
        }
    }

    fn quote_for_monthly(
        &self,
        plan: SubscriptionPlan,
        term: Term,
        monthly_sats: u64,
    ) -> Result<PrepayQuote, BillingError> {
        crate::credit_ledger::quote_commitment(plan.id, monthly_sats, term)
            .map_err(|e| BillingError::Quote(e.to_string()))
    }

    fn quote(&self, plan: SubscriptionPlan, term: Term) -> Result<PrepayQuote, BillingError> {
        let monthly_sats = self.monthly_sats(plan)?;
        self.quote_for_monthly(plan, term, monthly_sats)
    }

    /// Read-only quote including the USD target, reference rate and expiry.
    pub fn quote_response(
        &self,
        plan: SubscriptionPlan,
        term: Term,
    ) -> Result<QuoteResponse, BillingError> {
        let quote = self.quote(plan, term)?;
        let fx_rate_usd_per_btc = match self.pricing {
            PricingMode::Usd {
                reference_cents_per_btc,
                ..
            } => reference_cents_per_btc,
            _ => 0,
        };
        Ok(QuoteResponse {
            plan: plan.id.to_string(),
            monthly_sats: quote.monthly_sats,
            term: term.label().to_string(),
            service_months: quote.service_months,
            paid_months: quote.paid_months,
            prepay_sats: quote.prepay_sats,
            total_credit_sats: quote.total_credit_sats,
            bonus_ratio_bps: quote.bonus_ratio_bps,
            monthly_usd_cents: plan.usd_cents.unwrap_or(0),
            fx_rate_usd_per_btc,
            quote_expires_at: now_secs() + QUOTE_TTL_SECONDS,
        })
    }

    async fn lock_quote(
        &self,
        invoice_id: &str,
        plan: SubscriptionPlan,
        term: Term,
        quote: &PrepayQuote,
        expires_at: u64,
    ) -> Result<(), BillingError> {
        self.state
            .put_lock(
                invoice_id,
                RateLock {
                    plan_id: plan.id.to_string(),
                    monthly_sats: quote.monthly_sats,
                    term,
                    expires_at,
                },
            )
            .await
    }

    async fn locked_monthly_sats(
        &self,
        invoice_id: &str,
        plan: SubscriptionPlan,
        term: Term,
    ) -> Result<Option<u64>, BillingError> {
        let now = now_secs();
        let Some(lock) = self.state.get_lock(invoice_id).await? else {
            return Ok(None);
        };
        if now >= lock.expires_at {
            // The advertised quote TTL is authoritative: a lock past the
            // invoice lifetime is void, so the client must re-subscribe.
            self.state.delete_lock(invoice_id).await?;
            return Err(BillingError::QuoteExpired);
        }
        if lock.plan_id != plan.id || lock.term != term {
            return Err(BillingError::InvalidInvoice(
                "verify plan/term does not match the locked invoice".into(),
            ));
        }
        Ok(Some(lock.monthly_sats))
    }

    pub async fn subscribe(
        &self,
        plan: SubscriptionPlan,
        _tenant_id: &str,
        term: Term,
    ) -> Result<SubscribeInvoice, BillingError> {
        self.issuer.validate_plan(plan.tier)?;
        let quote = self.quote(plan, term)?;
        let invoice = self
            .backend
            .create_invoice(quote.prepay_sats, DEFAULT_INVOICE_EXPIRY_SECONDS)
            .await?;
        if invoice.invoice_id.trim().is_empty() || invoice.payment_request.trim().is_empty() {
            return Err(BillingError::InvalidInvoice(
                "missing invoice id or payment request".into(),
            ));
        }
        if invoice.amount_sats == 0 {
            return Err(BillingError::InvalidInvoice(
                "invoice amount is zero".into(),
            ));
        }
        self.lock_quote(&invoice.invoice_id, plan, term, &quote, invoice.expires_at)
            .await?;
        Ok(SubscribeInvoice {
            invoice_id: invoice.invoice_id,
            payment_request: invoice.payment_request,
            amount_sats: invoice.amount_sats,
            expires_at: invoice.expires_at,
            term: term.label().to_string(),
            service_months: quote.service_months,
            paid_months: quote.paid_months,
            total_credit_sats: quote.total_credit_sats,
            bonus_ratio_bps: quote.bonus_ratio_bps,
        })
    }

    pub async fn verify(
        &self,
        plan: SubscriptionPlan,
        tenant_id: &str,
        invoice_id: &str,
        term: Term,
        customer_type: CustomerType,
    ) -> Result<SubscriptionActivation, BillingError> {
        self.issuer.validate_activation(tenant_id, plan.tier)?;
        // Prefer the amount locked when the invoice was created so a rate move
        // between subscribe and verify cannot invalidate a paid invoice.
        let quote = match self.locked_monthly_sats(invoice_id, plan, term).await? {
            Some(monthly_sats) => self.quote_for_monthly(plan, term, monthly_sats)?,
            None => self.quote(plan, term)?,
        };
        let settled = self
            .backend
            .check_settled(invoice_id, quote.prepay_sats)
            .await?;
        if !settled {
            return Err(BillingError::NotSettled);
        }
        // Reserve the invoice before any credit mutation so a replay (or a
        // concurrent duplicate) cannot double-grant. With the Postgres backend
        // this `INSERT ... ON CONFLICT DO NOTHING` is the cross-replica
        // arbitration point. The reservation is rolled back only if the grant
        // itself fails, so a transient error is retryable.
        if !self.state.reserve_activation(invoice_id).await? {
            return Err(BillingError::AlreadyActivated);
        }
        let expires_at = now_secs() + DEFAULT_PERIOD_SECONDS;
        if let Err(e) = self.credits.grant(
            tenant_id,
            &quote,
            now_secs() + credit_expiry_seconds(customer_type),
            customer_type,
        ) {
            // The grant did not apply; release the reservation so the client
            // can retry the same settled invoice.
            let _ = self.state.release_activation(invoice_id).await;
            return Err(BillingError::Quote(e));
        }
        // From here the invoice is consumed. A key-mint failure leaves the
        // credits granted and the invoice reserved: retrying must not grant a
        // second time, so we fail closed and let the operator re-mint.
        let api_key = self
            .minter
            .mint(tenant_id, plan.tier, expires_at)
            .await
            .map_err(|e| BillingError::KeyMint(e.to_string()))?;
        // Best-effort cleanup of the now-consumed rate lock.
        let _ = self.state.delete_lock(invoice_id).await;
        let jwt = self.issuer.issue(tenant_id, plan.tier, expires_at);
        Ok(SubscriptionActivation {
            api_key,
            jwt,
            tier: plan.tier.to_string(),
            expires_at,
        })
    }

    pub fn balance(&self, tenant_id: &str) -> u64 {
        self.credits.balance(tenant_id)
    }

    pub fn draw(&self, tenant_id: &str, amount_sats: u64, now: u64) -> Result<u64, String> {
        self.credits.draw(tenant_id, amount_sats, now)
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Mints an unguessable `cxn_agent_<32-hex>` key on activation and, when a
/// durable store is configured, records its `SHA-256` hash so the managed-auth
/// path (`ManagedAuth::authenticate_bearer`) can resolve it immediately.
///
/// Without the store the key is returned but not registered, so it will not
/// authenticate — that path is only for tests and explicitly out-of-band keys.
pub struct StoreKeyMinter {
    store: Option<std::sync::Arc<dyn crate::mor_webhook::KeyStore>>,
}

impl StoreKeyMinter {
    pub fn new(store: Option<std::sync::Arc<dyn crate::mor_webhook::KeyStore>>) -> Self {
        Self { store }
    }
}

#[async_trait::async_trait]
impl KeyMinter for StoreKeyMinter {
    async fn mint(
        &self,
        tenant_id: &str,
        tier: &str,
        _expires_at: u64,
    ) -> Result<String, BillingError> {
        // Shared with the MoR webhook so the key format and hash can never drift.
        let (key, hash) = crate::mor_webhook::mint_key_material();
        if let Some(store) = self.store.as_ref() {
            store
                .mint_key(tenant_id, &hash, tier)
                .await
                .map_err(BillingError::KeyMint)?;
        }
        Ok(key)
    }
}

/// Issues Fusion HS256 JWTs on activation via `tenant::FusionJwt`.
pub struct FusionTokenIssuer {
    fusion: crate::tenant::FusionJwt,
}

impl FusionTokenIssuer {
    pub(crate) fn from_env() -> Self {
        let secret = std::env::var("FUSION_JWT_SECRET").ok();
        Self {
            fusion: crate::tenant::FusionJwt::new(secret),
        }
    }
}

impl TokenIssuer for FusionTokenIssuer {
    fn validate_activation(&self, tenant_id: &str, tier: &str) -> Result<(), BillingError> {
        // Exercise the same signer and verifier used by managed requests.
        // This token is local preflight data and is never returned or logged.
        let candidate = self.fusion.issue(tenant_id, tier, 60);
        self.fusion
            .verify(&candidate)
            .map(|_| ())
            .map_err(|_| BillingError::ActivationUnavailable)
    }

    fn issue(&self, tenant_id: &str, tier: &str, expires_at: u64) -> String {
        let ttl = expires_at.saturating_sub(now_secs()).max(60);
        self.fusion.issue(tenant_id, tier, ttl)
    }
}

/// Concrete billing service used by the HTTP handlers (fail-closed invoice
/// backend + durable key store + shared in-memory credit store).
type BillingService = LightningSubscriptionService<
    InvoiceBackendSelector,
    StoreKeyMinter,
    FusionTokenIssuer,
    std::sync::Arc<InMemoryCreditStore>,
>;

/// Selects the invoice backend from the environment.
///
/// `STRIKE_API_KEY` (with optional `STRIKE_API_BASE_URL`) selects the Strike
/// backend; otherwise the default lnbits-native [`HttpInvoiceBackend`] is used.
/// The choice is made once at startup, so a misconfiguration cannot flip
/// backends mid-run.
pub enum InvoiceBackendSelector {
    Lnbits(HttpInvoiceBackend),
    Strike(crate::billing_strike::StrikeInvoiceBackend),
}

impl InvoiceBackendSelector {
    pub(crate) fn from_env() -> Self {
        if let Some(strike) = crate::billing_strike::StrikeConfig::from_env() {
            tracing::info!(
                "Managed billing invoice backend: Strike ({})",
                strike.base_url
            );
            Self::Strike(crate::billing_strike::StrikeInvoiceBackend::new(Some(
                strike,
            )))
        } else {
            tracing::info!("Managed billing invoice backend: lnbits-native HTTP");
            Self::Lnbits(HttpInvoiceBackend::from_env())
        }
    }
}

#[async_trait::async_trait]
impl InvoiceBackend for InvoiceBackendSelector {
    async fn create_invoice(
        &self,
        amount_sats: u64,
        expiry_seconds: u64,
    ) -> Result<Invoice, BillingError> {
        match self {
            Self::Lnbits(backend) => backend.create_invoice(amount_sats, expiry_seconds).await,
            Self::Strike(backend) => backend.create_invoice(amount_sats, expiry_seconds).await,
        }
    }

    async fn check_settled(
        &self,
        invoice_id: &str,
        amount_sats: u64,
    ) -> Result<bool, BillingError> {
        match self {
            Self::Lnbits(backend) => backend.check_settled(invoice_id, amount_sats).await,
            Self::Strike(backend) => backend.check_settled(invoice_id, amount_sats).await,
        }
    }
}

/// The single process-wide metered credit store. Shared by the billing lane
/// (which grants on activation and draws per call) and the Genesis Credits
/// redemption sink (which grants relay credits), so a redeemed credit is
/// immediately spendable through the same balance.
fn shared_credit_store() -> &'static std::sync::Arc<InMemoryCreditStore> {
    static STORE: std::sync::OnceLock<std::sync::Arc<InMemoryCreditStore>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Arc::new(InMemoryCreditStore::new()))
}

/// The shared metered credit store as a trait object, for callers that need to
/// grant relay credits (the Genesis Credits redemption sink).
pub(crate) fn shared_credit_sink() -> std::sync::Arc<dyn CreditStore> {
    shared_credit_store().clone()
}

fn billing_service() -> &'static std::sync::Arc<BillingService> {
    static SVC: std::sync::OnceLock<std::sync::Arc<BillingService>> = std::sync::OnceLock::new();
    SVC.get_or_init(|| {
        let backend = InvoiceBackendSelector::from_env();
        let minter = StoreKeyMinter::new(crate::routes::mor_key_store_from_env());
        let issuer = FusionTokenIssuer::from_env();
        let credits = shared_credit_store().clone();
        let state = crate::billing_state::global()
            .unwrap_or_else(|| std::sync::Arc::new(InMemoryBillingState::default()));
        std::sync::Arc::new(
            LightningSubscriptionService::new(backend, minter, issuer, credits)
                .with_state(state)
                .with_pricing(PricingMode::from_env()),
        )
    })
}

#[derive(Deserialize)]
pub struct SubscribeRequest {
    pub plan: String,
    #[serde(default)]
    pub term: Option<String>,
}

#[derive(Deserialize)]
pub struct VerifyRequest {
    pub plan: String,
    pub tenant_id: String,
    pub invoice_id: String,
    #[serde(default)]
    pub term: Option<String>,
    /// `consumer` (default) or `commercial`. Unknown values fail closed to
    /// `consumer`; the commercial shorter-term path is counsel-gated.
    #[serde(default)]
    pub customer_type: Option<String>,
}

fn parse_req_term(term: Option<&str>) -> Result<Term, (axum::http::StatusCode, String)> {
    parse_term(term).map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))
}

pub(crate) async fn quote_handler(
    axum::Json(req): axum::Json<SubscribeRequest>,
) -> Result<axum::Json<QuoteResponse>, (axum::http::StatusCode, String)> {
    let plan = plan_by_id(&req.plan).ok_or_else(|| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            format!("unknown plan: {}", req.plan),
        )
    })?;
    let term = parse_req_term(req.term.as_deref())?;
    let quote = billing_service().quote_response(plan, term).map_err(|e| {
        let status = if e == BillingError::PricingUnavailable {
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        } else {
            axum::http::StatusCode::BAD_REQUEST
        };
        (status, e.to_string())
    })?;
    Ok(axum::Json(quote))
}

pub(crate) async fn subscribe_handler(
    axum::Json(req): axum::Json<SubscribeRequest>,
) -> Result<axum::Json<SubscribeInvoice>, (axum::http::StatusCode, String)> {
    let plan = plan_by_id(&req.plan).ok_or_else(|| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            format!("unknown plan: {}", req.plan),
        )
    })?;
    let term = parse_req_term(req.term.as_deref())?;
    let invoice = billing_service()
        .subscribe(plan, "", term)
        .await
        .map_err(|e| (axum::http::StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
    Ok(axum::Json(invoice))
}

pub(crate) async fn verify_handler(
    axum::Json(req): axum::Json<VerifyRequest>,
) -> Result<axum::Json<SubscriptionActivation>, (axum::http::StatusCode, String)> {
    let plan = plan_by_id(&req.plan).ok_or_else(|| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            format!("unknown plan: {}", req.plan),
        )
    })?;
    let term = parse_req_term(req.term.as_deref())?;
    let customer_type = CustomerType::parse(req.customer_type.as_deref());
    let activation = billing_service()
        .verify(plan, &req.tenant_id, &req.invoice_id, term, customer_type)
        .await
        .map_err(|e| {
            let status = match &e {
                BillingError::ActivationUnavailable | BillingError::PricingUnavailable => {
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }
                BillingError::QuoteExpired | BillingError::AlreadyActivated => {
                    axum::http::StatusCode::CONFLICT
                }
                BillingError::BillingState(_) => axum::http::StatusCode::SERVICE_UNAVAILABLE,
                _ => axum::http::StatusCode::PAYMENT_REQUIRED,
            };
            (status, e.to_string())
        })?;
    Ok(axum::Json(activation))
}

/// `GET /api/v1/agent/account` — read the authenticated tenant's account.
///
/// The managed-auth middleware has already proved the bearer key and inserted
/// the tenant context. This endpoint never accepts a tenant from the caller.
pub(crate) async fn managed_account_handler(
    Extension(ctx): Extension<TenantContext>,
) -> axum::Json<serde_json::Value> {
    let balance = billing_service().balance(&ctx.tenant_id);
    let base = std::env::var("PUBLIC_BASE_URL")
        .or_else(|_| std::env::var("GATEWAY_PUBLIC_BASE_URL"))
        .unwrap_or_else(|_| "https://api.conxian-labs.com".to_string())
        .trim_end_matches('/')
        .to_string();
    axum::Json(serde_json::json!({
        "tenant_id": ctx.tenant_id,
        "tier": ctx.tier,
        "balance_sats": balance,
        "endpoint_url": format!("{base}/api/v1/agent?tenant={}", ctx.tenant_id),
    }))
}

/// Read the caller's credit balance. The tenant is taken from the authenticated
/// `TenantContext` (set by `managed_auth_middleware`), never from the request,
/// so one tenant cannot read another's balance.
pub(crate) async fn balance_handler(
    Extension(ctx): Extension<TenantContext>,
) -> Result<axum::Json<BalanceResponse>, (axum::http::StatusCode, String)> {
    let balance = billing_service().balance(&ctx.tenant_id);
    Ok(axum::Json(BalanceResponse {
        tenant_id: ctx.tenant_id,
        balance_sats: balance,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sats_mode_prices_from_the_plan_floor_and_ignores_fiat() {
        assert_eq!(
            PricingMode::resolve(Some("sats"), None, 300),
            PricingMode::Legacy
        );
        assert_eq!(
            PricingMode::resolve(Some(" SATS "), Some("45914.00"), 300),
            PricingMode::Legacy,
            "an explicit sats mode must not be overridden by a USD reference"
        );
    }

    #[test]
    fn without_sats_mode_a_missing_reference_still_fails_closed() {
        assert_eq!(
            PricingMode::resolve(None, None, 300),
            PricingMode::Unavailable
        );
        assert_eq!(
            PricingMode::resolve(Some("usd"), None, 300),
            PricingMode::Unavailable
        );
        assert_eq!(
            PricingMode::resolve(Some("usd"), Some("not-a-rate"), 300),
            PricingMode::Unavailable
        );
    }

    #[test]
    fn usd_mode_derives_from_the_reference() {
        assert_eq!(
            PricingMode::resolve(None, Some("45914.00"), 300),
            PricingMode::Usd {
                reference_cents_per_btc: 4_591_400,
                buffer_bps: 300,
            }
        );
    }

    #[test]
    fn sats_mode_quotes_the_paid_plans_that_otherwise_503() {
        // Every plan carries a USD target now, so every plan would 503 while no
        // BILLING_BTC_USD_REFERENCE is configured. Under sats pricing they quote
        // their own declared floor instead.
        let s = svc(false, 0).with_pricing(PricingMode::Legacy);
        for plan in [
            PLAN_STARTER,
            PLAN_INDIE,
            PLAN_MANAGED,
            PLAN_BUSINESS,
            PLAN_ENTERPRISE,
        ] {
            assert!(plan.usd_cents.is_some());
            assert_eq!(s.monthly_sats(plan).unwrap(), plan.amount_sats);
        }
    }

    #[test]
    fn unavailable_pricing_still_rejects_the_paid_plans() {
        let s = svc(false, 0).with_pricing(PricingMode::Unavailable);
        assert_eq!(
            s.monthly_sats(PLAN_INDIE),
            Err(BillingError::PricingUnavailable)
        );
    }

    #[tokio::test]
    async fn managed_account_handler_is_scoped_to_the_authenticated_tenant() {
        let ctx = TenantContext {
            tenant_id: "tenant-account-scope".to_string(),
            tier: "business".to_string(),
        };
        let axum::Json(resp) = managed_account_handler(Extension(ctx)).await;
        assert_eq!(resp["tenant_id"], "tenant-account-scope");
        assert_eq!(resp["tier"], "business");
        let endpoint = resp["endpoint_url"]
            .as_str()
            .expect("account view carries an endpoint");
        assert!(
            endpoint.contains("tenant-account-scope"),
            "endpoint must address the caller's tenant, got {endpoint}"
        );
    }

    #[tokio::test]
    async fn balance_handler_is_scoped_to_the_authenticated_tenant() {
        let ctx = TenantContext {
            tenant_id: "tenant-balance-scope".to_string(),
            tier: "starter".to_string(),
        };
        let axum::Json(resp) = balance_handler(Extension(ctx)).await.unwrap();
        assert_eq!(resp.tenant_id, "tenant-balance-scope");
    }

    struct NoBackendCalls;

    /// Backend that behaves like a real, unconfigured HTTP backend: it fails
    /// closed without touching the network. Used to assert the preflight lets a
    /// valid activation through to invoice creation.
    struct UnconfiguredBackend;

    #[async_trait::async_trait]
    impl InvoiceBackend for UnconfiguredBackend {
        async fn create_invoice(&self, _: u64, _: u64) -> Result<Invoice, BillingError> {
            Err(BillingError::NoInvoiceCreateUrl)
        }

        async fn check_settled(&self, _: &str, _: u64) -> Result<bool, BillingError> {
            Err(BillingError::NoInvoiceCheckUrl)
        }
    }

    #[async_trait::async_trait]
    impl InvoiceBackend for NoBackendCalls {
        async fn create_invoice(&self, _: u64, _: u64) -> Result<Invoice, BillingError> {
            panic!("activation preflight must not create invoices");
        }

        async fn check_settled(&self, _: &str, _: u64) -> Result<bool, BillingError> {
            panic!("invalid activation must fail before backend lookup");
        }
    }

    struct FixtureInvoiceBackend {
        payment_request: &'static str,
        amount_sats: u64,
    }

    #[async_trait::async_trait]
    impl InvoiceBackend for FixtureInvoiceBackend {
        async fn create_invoice(&self, _: u64, _: u64) -> Result<Invoice, BillingError> {
            Ok(Invoice {
                invoice_id: "inv_fixture".into(),
                payment_request: self.payment_request.into(),
                amount_sats: self.amount_sats,
                expires_at: 0,
            })
        }

        async fn check_settled(&self, _: &str, _: u64) -> Result<bool, BillingError> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn invalid_production_issuer_never_grants_credit_or_contacts_backend() {
        for (secret, tenant, plan) in [
            (None, "tenant-42", PLAN_ENTERPRISE),
            (Some(""), "tenant-42", PLAN_ENTERPRISE),
            (Some("fixture-secret"), "", PLAN_ENTERPRISE),
            (Some("fixture-secret"), "tenant\n42", PLAN_ENTERPRISE),
        ] {
            let service = LightningSubscriptionService::new(
                NoBackendCalls,
                FixedMinter,
                FusionTokenIssuer {
                    fusion: crate::tenant::FusionJwt::new(secret.map(str::to_owned)),
                },
                InMemoryCreditStore::new(),
            );
            assert_eq!(
                service
                    .verify(
                        plan,
                        tenant,
                        "fixture-invoice",
                        Term::Monthly,
                        CustomerType::Consumer
                    )
                    .await
                    .unwrap_err(),
                BillingError::ActivationUnavailable
            );
            assert_eq!(service.balance(tenant), 0);
        }
    }

    #[tokio::test]
    async fn valid_issuer_and_plan_pass_activation_preflight() {
        // A valid secret + real plan tier must pass the activation preflight and
        // reach invoice creation; an unconfigured backend then fails closed with
        // NoInvoiceCreateUrl, not ActivationUnavailable. Regression guard for the
        // plan-tier allowlist that previously rejected every subscription tier.
        let service = LightningSubscriptionService::new(
            UnconfiguredBackend,
            FixedMinter,
            FusionTokenIssuer {
                fusion: crate::tenant::FusionJwt::new(Some("fixture-secret".into())),
            },
            InMemoryCreditStore::new(),
        );
        assert_eq!(
            service
                .subscribe(PLAN_INDIE, "", Term::Monthly)
                .await
                .unwrap_err(),
            BillingError::NoInvoiceCreateUrl
        );
    }

    #[tokio::test]
    async fn subscribe_rejects_an_unusable_invoice() {
        for (payment_request, amount_sats) in [("", PLAN_INDIE.amount_sats), ("lnbc1u1p...", 0)] {
            let service = LightningSubscriptionService::new(
                FixtureInvoiceBackend {
                    payment_request,
                    amount_sats,
                },
                FixedMinter,
                FusionTokenIssuer {
                    fusion: crate::tenant::FusionJwt::new(Some("fixture-secret".into())),
                },
                InMemoryCreditStore::new(),
            );
            assert!(matches!(
                service
                    .subscribe(PLAN_INDIE, "", Term::Monthly)
                    .await
                    .unwrap_err(),
                BillingError::InvalidInvoice(_)
            ));
        }
    }

    #[tokio::test]
    async fn invalid_production_plan_never_creates_an_invoice() {
        for (secret, plan) in [(None, PLAN_ENTERPRISE), (Some(""), PLAN_ENTERPRISE)] {
            let service = LightningSubscriptionService::new(
                NoBackendCalls,
                FixedMinter,
                FusionTokenIssuer {
                    fusion: crate::tenant::FusionJwt::new(secret.map(str::to_owned)),
                },
                InMemoryCreditStore::new(),
            );
            assert_eq!(
                service
                    .subscribe(plan, "", Term::Monthly)
                    .await
                    .unwrap_err(),
                BillingError::ActivationUnavailable
            );
        }
    }

    #[tokio::test]
    async fn invalid_http_activation_returns_unavailable_without_configuration_details() {
        let error = verify_handler(axum::Json(VerifyRequest {
            plan: "enterprise".into(),
            tenant_id: String::new(),
            invoice_id: "fixture-never-looked-up".into(),
            term: Some("monthly".into()),
            customer_type: None,
        }))
        .await
        .unwrap_err();
        assert_eq!(error.0, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.1, "subscription activation unavailable");
    }

    #[test]
    fn production_token_issuer_obeys_managed_auth_lifetime_contract() {
        let issuer = FusionTokenIssuer {
            fusion: crate::tenant::FusionJwt::new(Some("billing-fixture-secret".into())),
        };
        let token = issuer.issue(
            "tenant-42",
            "enterprise",
            now_secs() + DEFAULT_PERIOD_SECONDS,
        );
        let tenant = issuer
            .fusion
            .verify(&token)
            .expect("issued token accepted by managed auth");
        assert_eq!(tenant.tenant_id, "tenant-42");
        assert_eq!(tenant.tier, "enterprise");
    }

    struct MockBackend {
        settled: bool,
        amount: u64,
    }

    #[async_trait::async_trait]
    impl InvoiceBackend for MockBackend {
        async fn create_invoice(
            &self,
            amount_sats: u64,
            expiry_seconds: u64,
        ) -> Result<Invoice, BillingError> {
            Ok(Invoice {
                invoice_id: "inv_1".into(),
                payment_request: "lnbc...".into(),
                amount_sats,
                expires_at: now_secs() + expiry_seconds,
            })
        }

        async fn check_settled(
            &self,
            _invoice_id: &str,
            _amount_sats: u64,
        ) -> Result<bool, BillingError> {
            if self.amount != _amount_sats {
                return Err(BillingError::AmountMismatch {
                    expected: _amount_sats,
                    got: self.amount,
                });
            }
            Ok(self.settled)
        }
    }

    struct FixedMinter;
    #[async_trait::async_trait]
    impl KeyMinter for FixedMinter {
        async fn mint(
            &self,
            tenant_id: &str,
            _tier: &str,
            _expires_at: u64,
        ) -> Result<String, BillingError> {
            Ok(format!("cxn_agent_{tenant_id}"))
        }
    }

    struct FixedIssuer;
    impl TokenIssuer for FixedIssuer {
        fn validate_activation(&self, _tenant_id: &str, _tier: &str) -> Result<(), BillingError> {
            Ok(())
        }

        fn issue(&self, tenant_id: &str, tier: &str, _expires_at: u64) -> String {
            format!("jwt.{tenant_id}.{tier}")
        }
    }

    fn svc(
        settled: bool,
        amount: u64,
    ) -> LightningSubscriptionService<MockBackend, FixedMinter, FixedIssuer, InMemoryCreditStore>
    {
        LightningSubscriptionService::new(
            MockBackend { settled, amount },
            FixedMinter,
            FixedIssuer,
            InMemoryCreditStore::new(),
        )
    }

    #[tokio::test]
    async fn subscribe_returns_invoice() {
        let s = svc(false, PLAN_PRO_AMOUNT_SATS);
        let inv = s
            .subscribe(PLAN_PRO, "tenant-1", Term::Monthly)
            .await
            .unwrap();
        assert_eq!(inv.invoice_id, "inv_1");
        assert_eq!(inv.amount_sats, PLAN_PRO_AMOUNT_SATS);
        assert_eq!(inv.term, "monthly");
    }

    #[tokio::test]
    async fn subscribe_annual_invoices_prepay_and_credits() {
        let s = svc(false, 0);
        let inv = s.subscribe(PLAN_INDIE, "t", Term::Annual).await.unwrap();
        assert_eq!(inv.amount_sats, PLAN_INDIE_AMOUNT_SATS * 10);
        assert_eq!(inv.term, "annual");
        assert_eq!(inv.total_credit_sats, PLAN_INDIE_AMOUNT_SATS * 15);
        assert_eq!(inv.bonus_ratio_bps, 15_000);
    }

    #[tokio::test]
    async fn verify_settled_mints_key_and_jwt() {
        let s = svc(true, PLAN_PRO_AMOUNT_SATS);
        let act = s
            .verify(
                PLAN_PRO,
                "tenant-1",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap();
        assert_eq!(act.api_key, "cxn_agent_tenant-1");
        assert_eq!(act.jwt, "jwt.tenant-1.pro");
        assert_eq!(act.tier, "pro");
        // Monthly grants exactly one month of credit.
        assert_eq!(s.balance("tenant-1"), PLAN_PRO_AMOUNT_SATS);
    }

    #[tokio::test]
    async fn verify_annual_grants_full_credit_balance() {
        let annual_prepay = PLAN_INDIE_AMOUNT_SATS * 10;
        let s = svc(true, annual_prepay);
        let act = s
            .verify(
                PLAN_INDIE,
                "tenant-1",
                "inv_1",
                Term::Annual,
                CustomerType::Consumer,
            )
            .await
            .unwrap();
        assert_eq!(act.tier, "indie");
        // 1.5x of prepay = 15 months of list value in sats.
        assert_eq!(s.balance("tenant-1"), PLAN_INDIE_AMOUNT_SATS * 15);
    }

    #[tokio::test]
    async fn verify_unsettled_fails_closed() {
        let s = svc(false, PLAN_PRO_AMOUNT_SATS);
        let err = s
            .verify(
                PLAN_PRO,
                "tenant-1",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap_err();
        assert_eq!(err, BillingError::NotSettled);
    }

    #[tokio::test]
    async fn verify_amount_mismatch_fails_closed() {
        let s = svc(true, PLAN_PRO_AMOUNT_SATS - 1);
        let err = s
            .verify(
                PLAN_PRO,
                "tenant-1",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, BillingError::AmountMismatch { .. }));
    }

    #[test]
    fn parse_term_maps_labels() {
        assert_eq!(parse_term(None).unwrap(), Term::Monthly);
        assert_eq!(parse_term(Some("annual")).unwrap(), Term::Annual);
        assert_eq!(
            parse_term(Some("bulk-2y")).unwrap(),
            Term::Bulk { years: 2 }
        );
        assert_eq!(parse_term(Some("3y")).unwrap(), Term::Bulk { years: 3 });
        assert!(parse_term(Some("weekly")).is_err());
    }

    #[test]
    fn in_memory_credit_store_grants_and_reads() {
        let store = InMemoryCreditStore::new();
        let q =
            crate::credit_ledger::quote_commitment("indie", PLAN_INDIE_AMOUNT_SATS, Term::Annual)
                .unwrap();
        store.grant("t1", &q, 99, CustomerType::Consumer).unwrap();
        assert_eq!(store.balance("t1"), q.total_credit_sats);
        assert_eq!(store.balance("unknown"), 0);
        // Draw-down returns the remaining balance and fails closed on shortfall.
        let remaining = store.draw("t1", 1_000, 1).unwrap();
        assert_eq!(remaining, q.total_credit_sats - 1_000);
        assert!(store.draw("t1", u64::MAX, 1).is_err());
        assert!(store.draw("unknown", 1, 1).is_err());
    }

    #[test]
    fn consumer_credit_grant_survives_past_two_years() {
        let store = InMemoryCreditStore::new();
        let q =
            crate::credit_ledger::quote_commitment("indie", PLAN_INDIE_AMOUNT_SATS, Term::Monthly)
                .unwrap();
        let expires_at = credit_expiry_seconds(CustomerType::Consumer);
        store
            .grant("t1", &q, expires_at, CustomerType::Consumer)
            .unwrap();
        let two_years = 2 * 366 * 24 * 3600;
        assert!(store.draw("t1", 1, two_years).is_ok());
        assert!(store.draw("t1", 1, expires_at + 1).is_err());
    }

    #[test]
    fn plan_catalog_matches_canonical_sats() {
        assert_eq!(PLAN_PRO_AMOUNT_SATS, 100_000);
        assert_eq!(PLAN_ENTERPRISE_AMOUNT_SATS, 1_000_000);
        assert_eq!(plan_by_id("pro"), Some(PLAN_PRO));
        assert_eq!(plan_by_id("enterprise"), Some(PLAN_ENTERPRISE));
        assert_eq!(plan_by_id("nope"), None);
    }

    #[tokio::test]
    async fn http_backend_fails_closed_without_urls() {
        let b = HttpInvoiceBackend::new(None, None, None);
        assert!(matches!(
            b.create_invoice(1000, 3600).await,
            Err(BillingError::NoInvoiceCreateUrl)
        ));
        assert!(matches!(
            b.check_settled("inv_1", 1000).await,
            Err(BillingError::NoInvoiceCheckUrl)
        ));
    }

    #[test]
    fn read_settled_handles_fakewallet_and_real_lnbits_shapes() {
        // FakeWallet unpaid: paid=false + status=pending + preimage=null.
        let fw = serde_json::json!({"paid": false, "status": "pending", "preimage": null});
        assert_eq!(read_settled(&fw), Some(false));
        // FakeWallet settled: paid=true.
        let fw_paid = serde_json::json!({"paid": true, "status": "paid", "preimage": null});
        assert_eq!(read_settled(&fw_paid), Some(true));
        // Real lnbits: pending=false => settled; pending=true => unsettled.
        assert_eq!(
            read_settled(&serde_json::json!({"pending": false})),
            Some(true)
        );
        assert_eq!(
            read_settled(&serde_json::json!({"pending": true})),
            Some(false)
        );
        // A null preimage must NOT count as settled (regression guard).
        let real_pre = serde_json::json!({"preimage": "abc123"});
        assert_eq!(read_settled(&real_pre), Some(true));
        assert_eq!(read_settled(&serde_json::json!({"preimage": null})), None);
    }

    #[test]
    fn read_amount_handles_msat_and_details() {
        // FakeWallet nests amount under `details` (msat).
        assert_eq!(
            read_amount(&serde_json::json!({"details": {"amount": 100000000}})),
            Some(100000)
        );
        // Real lnbits top-level `amount` (msat).
        assert_eq!(
            read_amount(&serde_json::json!({"amount": 100000000})),
            Some(100000)
        );
    }

    /// Records every `mint_key` call so the test can assert the durable
    /// registration that makes a minted key authenticable.
    #[derive(Default)]
    struct RecordingStore {
        minted: std::sync::Mutex<Vec<(String, String, String)>>,
    }

    #[async_trait::async_trait]
    impl crate::mor_webhook::KeyStore for RecordingStore {
        async fn apply_event_atomic(
            &self,
            _e: &crate::mor_webhook::SubscriptionEvent,
        ) -> Result<crate::mor_webhook::ApplyOutcome, String> {
            Err("not used".into())
        }
        async fn record_event(&self, _e: &str, _t: &str, _tenant: &str) -> Result<bool, String> {
            Ok(true)
        }
        async fn revoke_active(&self, _tenant: &str) -> Result<u64, String> {
            Ok(0)
        }
        async fn mint_key(
            &self,
            tenant_id: &str,
            api_key_hash: &str,
            tier: &str,
        ) -> Result<(), String> {
            self.minted.lock().unwrap().push((
                tenant_id.to_string(),
                api_key_hash.to_string(),
                tier.to_string(),
            ));
            Ok(())
        }
        async fn active_key(
            &self,
            _tenant: &str,
        ) -> Result<Option<crate::mor_webhook::StoredKey>, String> {
            Ok(None)
        }
        async fn active_key_by_hash(
            &self,
            _hash: &str,
        ) -> Result<Option<crate::mor_webhook::StoredKey>, String> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn store_minter_mints_unguessable_key_and_registers_its_hash() {
        let store = std::sync::Arc::new(RecordingStore::default());
        let minter = StoreKeyMinter::new(Some(store.clone()));
        let key = minter.mint("tenant-42", "indie", u64::MAX).await.unwrap();

        // Unguessable shape, not the old forgeable `cxn_agent_<tenant>`.
        assert!(key.starts_with("cxn_agent_"));
        assert_ne!(key, "cxn_agent_tenant-42");
        assert_eq!(key.len(), "cxn_agent_".len() + 32);

        // The SHA-256 hash of exactly this key is what the store received, so
        // `ManagedAuth::authenticate_bearer` can resolve it.
        let recorded = store.minted.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "tenant-42");
        assert_eq!(recorded[0].1, crate::mor_webhook::hash_key(&key));
        assert_eq!(recorded[0].2, "indie");
    }

    #[tokio::test]
    async fn store_minter_without_store_still_returns_a_key() {
        let minter = StoreKeyMinter::new(None);
        let key = minter.mint("tenant-9", "indie", u64::MAX).await.unwrap();
        assert!(key.starts_with("cxn_agent_"));
        assert_eq!(key.len(), "cxn_agent_".len() + 32);
    }

    // -- USD-target quote and rate lock (gateway#1242) ----------------------

    #[test]
    fn parses_declared_usd_reference_to_cents() {
        assert_eq!(parse_usd_per_btc_cents("45914"), Some(4_591_400));
        assert_eq!(parse_usd_per_btc_cents("45914.5"), Some(4_591_450));
        assert_eq!(parse_usd_per_btc_cents("$45,914.00"), Some(4_591_400));
        assert_eq!(parse_usd_per_btc_cents(" 45914.999 "), Some(4_591_499));
        assert_eq!(parse_usd_per_btc_cents(""), None);
        assert_eq!(parse_usd_per_btc_cents("abc"), None);
        assert_eq!(parse_usd_per_btc_cents("0"), None);
    }

    #[test]
    fn usd_target_converts_to_sats_with_buffer_and_rounds_up() {
        // At $45,914 with a 300 bps buffer, one row per rung of the price book.
        // Rounding up means the business is never short-changed by truncation.
        for (target, expected) in [
            (PLAN_STARTER_USD_CENTS, 42_624),      // $19
            (PLAN_INDIE_USD_CENTS, 222_090),       // $99
            (PLAN_MANAGED_USD_CENTS, 448_665),     // $200
            (PLAN_BUSINESS_USD_CENTS, 670_755),    // $299
            (PLAN_ENTERPRISE_USD_CENTS, 6_729_974), // $3,000 floor
        ] {
            assert_eq!(
                sats_for_usd_cents(target.unwrap(), 4_591_400, 300),
                Some(expected),
                "target {target:?} must convert to {expected} sats"
            );
        }
        assert_eq!(sats_for_usd_cents(1, 3, 0), Some(33_333_334));
        assert_eq!(sats_for_usd_cents(100, 0, 300), None);
    }

    /// The ladder the price book publishes, in cents. A silent disagreement
    /// here is how indie came to be charged $29 against a $99 book price.
    #[test]
    fn usd_targets_match_the_price_book_ladder() {
        assert_eq!(
            [
                ("starter", PLAN_STARTER.usd_cents),
                ("indie", PLAN_INDIE.usd_cents),
                ("managed_base", PLAN_MANAGED.usd_cents),
                ("business", PLAN_BUSINESS.usd_cents),
                ("enterprise", PLAN_ENTERPRISE.usd_cents),
            ],
            [
                ("starter", Some(1_900)),
                ("indie", Some(9_900)),
                ("managed_base", Some(20_000)),
                ("business", Some(29_900)),
                ("enterprise", Some(300_000)),
            ],
            "ops/commercial/price_book.v1.json is the source; this table mirrors it"
        );
        // Every plan carries a target, so no plan can silently fall back to a
        // stale sats floor.
        for plan in [
            PLAN_STARTER,
            PLAN_INDIE,
            PLAN_MANAGED,
            PLAN_BUSINESS,
            PLAN_ENTERPRISE,
            PLAN_PRO,
        ] {
            assert!(plan.usd_cents.is_some(), "{} has no USD target", plan.id);
        }
        assert_eq!(plan_by_id("managed_base"), Some(PLAN_MANAGED));
        assert_eq!(plan_by_id("managed"), Some(PLAN_MANAGED));
    }

    fn usd_svc(
        rate_cents_per_btc: u64,
        buffer_bps: u64,
        backend_amount: u64,
        settled: bool,
    ) -> LightningSubscriptionService<MockBackend, FixedMinter, FixedIssuer, InMemoryCreditStore>
    {
        LightningSubscriptionService::new(
            MockBackend {
                settled,
                amount: backend_amount,
            },
            FixedMinter,
            FixedIssuer,
            InMemoryCreditStore::new(),
        )
        .with_pricing(PricingMode::Usd {
            reference_cents_per_btc: rate_cents_per_btc,
            buffer_bps,
        })
    }

    #[test]
    fn quote_response_carries_usd_target_rate_and_expiry() {
        let s = usd_svc(4_591_400, 300, 0, false);
        let q = s.quote_response(PLAN_INDIE, Term::Monthly).unwrap();
        assert_eq!(q.plan, "indie");
        assert_eq!(q.monthly_sats, 222_090);
        assert_eq!(q.monthly_usd_cents, 9_900);
        assert_eq!(q.fx_rate_usd_per_btc, 4_591_400);
        assert!(q.quote_expires_at >= now_secs());
        // The pre-existing field keeps its shape and is still populated.
        assert_eq!(q.prepay_sats, 222_090);
    }

    #[test]
    fn missing_reference_fails_closed_for_usd_targets() {
        let s = LightningSubscriptionService::new(
            NoBackendCalls,
            FixedMinter,
            FixedIssuer,
            InMemoryCreditStore::new(),
        )
        .with_pricing(PricingMode::Unavailable);
        assert_eq!(
            s.quote_response(PLAN_INDIE, Term::Monthly).unwrap_err(),
            BillingError::PricingUnavailable
        );
        assert_eq!(
            s.quote_response(PLAN_BUSINESS, Term::Monthly).unwrap_err(),
            BillingError::PricingUnavailable
        );
        // Enterprise used to be exempt and quoted its 1,000,000 sats floor
        // (~$900), a third of the published floor. It now fails closed too:
        // charging a stale sats number is worse than refusing the quote.
        for plan in [PLAN_STARTER, PLAN_MANAGED, PLAN_ENTERPRISE] {
            assert_eq!(
                s.quote_response(plan, Term::Monthly).unwrap_err(),
                BillingError::PricingUnavailable,
                "{} must fail closed rather than quote its sats floor",
                plan.id
            );
        }
    }

    #[tokio::test]
    async fn verify_uses_the_locked_amount_when_the_rate_moves() {
        let rate_a = 4_591_400; // $45,914
        let locked = sats_for_usd_cents(PLAN_INDIE_USD_CENTS.unwrap(), rate_a, 300).unwrap();
        let mut s = usd_svc(rate_a, 300, locked, true);
        let inv = s
            .subscribe(PLAN_INDIE, "tenant-lock", Term::Monthly)
            .await
            .unwrap();
        assert_eq!(inv.amount_sats, locked);

        // Rate halves between subscribe and verify. A recompute would expect
        // roughly double the locked amount and the backend would reject it;
        // the invoice's locked amount must win.
        s.pricing = PricingMode::Usd {
            reference_cents_per_btc: rate_a / 2,
            buffer_bps: 300,
        };
        let act = s
            .verify(
                PLAN_INDIE,
                "tenant-lock",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap();
        assert_eq!(act.tier, "indie");
        assert_eq!(s.balance("tenant-lock"), locked);
    }

    #[tokio::test]
    async fn verify_rejects_a_locked_invoice_for_a_different_plan_or_term() {
        let s = usd_svc(4_591_400, 300, 65_057, true);
        s.subscribe(PLAN_INDIE, "tenant-lock", Term::Monthly)
            .await
            .unwrap();
        let err = s
            .verify(
                PLAN_BUSINESS,
                "tenant-lock",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, BillingError::InvalidInvoice(_)));
    }

    // -- rate-lock TTL and per-invoice idempotency (gateway#1242) ------------

    #[tokio::test]
    async fn verify_is_idempotent_per_invoice() {
        let s = svc(true, PLAN_PRO_AMOUNT_SATS);
        s.subscribe(PLAN_PRO, "tenant-idem", Term::Monthly)
            .await
            .unwrap();
        let first = s
            .verify(
                PLAN_PRO,
                "tenant-idem",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap();
        assert_eq!(first.tier, PLAN_PRO.tier);
        let balance_after_first = s.balance("tenant-idem");
        assert!(balance_after_first > 0);

        // A replayed verify of the same settled invoice must not grant again.
        let err = s
            .verify(
                PLAN_PRO,
                "tenant-idem",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap_err();
        assert_eq!(err, BillingError::AlreadyActivated);
        assert_eq!(s.balance("tenant-idem"), balance_after_first);
    }

    #[tokio::test]
    async fn expired_rate_lock_is_rejected() {
        let s = svc(true, PLAN_PRO_AMOUNT_SATS);
        s.subscribe(PLAN_PRO, "tenant-exp", Term::Monthly)
            .await
            .unwrap();
        // Force the lock past the invoice lifetime it was bound to.
        let mut lock = s
            .state
            .get_lock("inv_1")
            .await
            .unwrap()
            .expect("lock present");
        lock.expires_at = now_secs().saturating_sub(1);
        s.state.put_lock("inv_1", lock).await.unwrap();
        let err = s
            .verify(
                PLAN_PRO,
                "tenant-exp",
                "inv_1",
                Term::Monthly,
                CustomerType::Consumer,
            )
            .await
            .unwrap_err();
        assert_eq!(err, BillingError::QuoteExpired);
        assert_eq!(s.balance("tenant-exp"), 0);
    }
    #[test]
    fn a_fresh_reference_prices_in_usd() {
        let mode = resolve_pricing(4_591_400, 300, Some(2), 24);
        assert!(matches!(mode, PricingMode::Usd { .. }), "{mode:?}");
    }

    #[test]
    fn an_undated_reference_stays_usable() {
        // Backwards compatible: deployments that set only the rate keep working,
        // but readiness reports the reference as undated.
        let mode = resolve_pricing(4_591_400, 300, None, 24);
        assert!(matches!(mode, PricingMode::Usd { .. }), "{mode:?}");
    }

    #[test]
    fn a_stale_reference_fails_closed_rather_than_mispricing() {
        let mode = resolve_pricing(4_591_400, 300, Some(43 * 24), 24);
        match mode {
            PricingMode::Stale {
                age_hours,
                max_age_hours,
                ..
            } => {
                assert_eq!(age_hours, 43 * 24);
                assert_eq!(max_age_hours, 24);
            }
            other => panic!("expected Stale, got {other:?}"),
        }
    }

    #[test]
    fn the_stale_error_names_the_age_and_the_fix() {
        let message = BillingError::PricingStale {
            age_hours: 1032,
            max_age_hours: 24,
        }
        .to_string();
        assert!(message.contains("1032h"), "{message}");
        assert!(
            message.contains("BILLING_BTC_USD_REFERENCE_AS_OF"),
            "{message}"
        );
    }
}
