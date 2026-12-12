//! Read-only, multi-asset liquidity snapshot and rebalance planning.
//!
//! This module never moves funds. It reports what each configured source
//! actually returns, marks every unconfigured or failing source as
//! unavailable, and produces deterministic rebalance *proposals* for an
//! operator (or a separate executor) to act on.
//!
//! Fail-closed rules:
//! * A source that errors is reported in `unavailable`; it is never treated as
//!   a zero balance.
//! * A venue with no wired balance source is listed in `unavailable` so the
//!   gap is visible instead of silently omitted.
//! * The HTTP route is mounted only when `LIQUIDITY_ENABLED` is truthy.

use async_trait::async_trait;
use axum::{extract::Extension, Json};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

/// Mounts `GET /api/v1/liquidity/snapshot` when truthy.
pub const LIQUIDITY_ENABLED_ENV: &str = "LIQUIDITY_ENABLED";
/// Optional JSON policy. Invalid JSON falls back to the safe default and logs.
pub const LIQUIDITY_POLICY_ENV: &str = "LIQUIDITY_POLICY_JSON";

/// A balance reported by one venue for one asset.
///
/// `available` is an integer in `unit`: `minor` for fiat (ISO 4217 subunits)
/// and `sats` for Bitcoin/Lightning. Never a float.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetPosition {
    pub asset: String,
    pub venue: String,
    pub available: u128,
    pub unit: String,
    pub as_of: u64,
}

/// A venue that could not be read, with a non-secret reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableSource {
    pub venue: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiquiditySnapshot {
    pub as_of: u64,
    pub positions: Vec<AssetPosition>,
    pub unavailable: Vec<UnavailableSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiquidityPolicy {
    /// Minimum operating balance per asset, in that asset's position unit.
    pub min_operating: BTreeMap<String, u128>,
    /// Maximum share of an asset's total that one venue may hold, in bps.
    pub max_venue_concentration_bps: u16,
    /// Target reserve per asset. A total above this may be swept.
    pub target_reserve: BTreeMap<String, u128>,
}

impl Default for LiquidityPolicy {
    fn default() -> Self {
        Self {
            min_operating: BTreeMap::new(),
            max_venue_concentration_bps: 8_000,
            target_reserve: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalAction {
    /// Add funds from outside the observed venues.
    TopUp,
    /// Move funds between observed venues.
    Move,
    /// Move surplus to the reserve venue.
    Sweep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebalanceProposal {
    pub asset: String,
    pub action: ProposalAction,
    pub from_venue: String,
    pub to_venue: String,
    pub amount: u128,
    pub reason: String,
}

/// A gap the policy cannot close with the observed venues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiquidityGap {
    pub asset: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LiquidityPlan {
    pub proposals: Vec<RebalanceProposal>,
    pub gaps: Vec<LiquidityGap>,
}

/// A source of positions. Implementations must return an error (not a zero
/// balance) when they cannot read the venue.
#[async_trait]
pub trait LiquiditySource: Send + Sync {
    fn venue(&self) -> &'static str;
    async fn positions(&self) -> Result<Vec<AssetPosition>, String>;
}

/// Paystack `GET /balance`, which returns one row per currency in subunits.
pub struct PaystackBalanceSource {
    secret_key: String,
    api_base: String,
}

impl PaystackBalanceSource {
    pub fn new(secret_key: impl Into<String>, api_base: impl Into<String>) -> Self {
        Self {
            secret_key: secret_key.into(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn from_env() -> Option<Self> {
        let secret_key = env_nonempty("PAYSTACK_SECRET_KEY")?;
        let api_base = env_nonempty("PAYSTACK_API_BASE")
            .unwrap_or_else(|| "https://api.paystack.co".to_string());
        Some(Self::new(secret_key, api_base))
    }
}

#[async_trait]
impl LiquiditySource for PaystackBalanceSource {
    fn venue(&self) -> &'static str {
        "paystack"
    }

    async fn positions(&self) -> Result<Vec<AssetPosition>, String> {
        let url = format!("{}/balance", self.api_base);
        let response = reqwest::Client::new()
            .get(&url)
            .bearer_auth(&self.secret_key)
            .send()
            .await
            .map_err(|e| format!("paystack balance request failed: {e}"))?;
        let status = response.status();
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("paystack balance response was not JSON: {e}"))?;
        if !status.is_success() || body.get("status").and_then(|v| v.as_bool()) != Some(true) {
            return Err(format!("paystack balance returned HTTP {status}"));
        }
        let rows = body
            .get("data")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "paystack balance response has no data array".to_string())?;
        let now = now_secs();
        let mut positions = Vec::with_capacity(rows.len());
        for row in rows {
            let currency = row
                .get("currency")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "paystack balance row missing currency".to_string())?;
            let balance = row
                .get("balance")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| "paystack balance row missing balance".to_string())?;
            positions.push(AssetPosition {
                asset: currency.to_ascii_uppercase(),
                venue: "paystack".to_string(),
                available: balance as u128,
                unit: "minor".to_string(),
                as_of: now,
            });
        }
        Ok(positions)
    }
}

/// Lightning wallet balance via NIP-47 `get_balance` over the configured NWC
/// connection. Reported in satoshis.
pub struct NwcBalanceSource {
    backend: crate::nwc_backend::NwcLightningBackend,
}

impl NwcBalanceSource {
    pub fn from_env() -> Option<Self> {
        let uri = env_nonempty("NWC_URI")?;
        let connection = crate::nostr::NwcConnection::parse_uri(&uri).ok()?;
        Some(Self {
            backend: crate::nwc_backend::NwcLightningBackend::new(connection),
        })
    }
}

#[async_trait]
impl LiquiditySource for NwcBalanceSource {
    fn venue(&self) -> &'static str {
        "lightning-nwc"
    }

    async fn positions(&self) -> Result<Vec<AssetPosition>, String> {
        let sats = self
            .backend
            .balance_sats()
            .await
            .map_err(|e| format!("NWC get_balance failed: {e:?}"))?;
        Ok(vec![AssetPosition {
            asset: "BTC".to_string(),
            venue: "lightning-nwc".to_string(),
            available: sats as u128,
            unit: "sats".to_string(),
            as_of: now_secs(),
        }])
    }
}

/// Venues that have no balance reader yet. They are always reported as
/// unavailable so the snapshot shows the full surface instead of pretending
/// the venue does not exist.
const DECLARED_UNAVAILABLE: &[(&str, &str)] = &[
    (
        "bitcoin-core",
        "Bitcoin Core wallet balance RPC is not wired; use a dedicated treasury wallet adapter",
    ),
    (
        "liquid-elements",
        "Elements node is read-only height probing; no wallet balance adapter",
    ),
    ("payfast", "no Payfast adapter and no balance API"),
    ("stitch", "no Stitch balance source wired"),
    ("ozow", "no Ozow balance source wired"),
    (
        "fedimint",
        "mint liquidity is read from proof metadata only; no live balance source",
    ),
];

pub struct LiquidityService {
    sources: Vec<Box<dyn LiquiditySource>>,
    policy: LiquidityPolicy,
}

impl LiquidityService {
    /// Returns `None` unless `LIQUIDITY_ENABLED` is truthy, so the route stays
    /// unmounted by default.
    pub fn from_env() -> Option<Self> {
        if !truthy(std::env::var(LIQUIDITY_ENABLED_ENV).ok()) {
            return None;
        }
        let mut sources: Vec<Box<dyn LiquiditySource>> = Vec::new();
        if let Some(source) = PaystackBalanceSource::from_env() {
            sources.push(Box::new(source));
        }
        if let Some(source) = NwcBalanceSource::from_env() {
            sources.push(Box::new(source));
        }
        Some(Self {
            sources,
            policy: policy_from_env(),
        })
    }

    pub async fn snapshot(&self) -> LiquiditySnapshot {
        let mut positions = Vec::new();
        let mut unavailable = Vec::new();
        for source in &self.sources {
            match source.positions().await {
                Ok(mut found) => positions.append(&mut found),
                Err(reason) => unavailable.push(UnavailableSource {
                    venue: source.venue().to_string(),
                    reason,
                }),
            }
        }
        for (venue, reason) in DECLARED_UNAVAILABLE {
            if !self.sources.iter().any(|source| source.venue() == *venue) {
                unavailable.push(UnavailableSource {
                    venue: (*venue).to_string(),
                    reason: (*reason).to_string(),
                });
            }
        }
        positions.sort_by(|a, b| {
            (a.asset.as_str(), a.venue.as_str()).cmp(&(b.asset.as_str(), b.venue.as_str()))
        });
        unavailable.sort_by(|a, b| a.venue.cmp(&b.venue));
        LiquiditySnapshot {
            as_of: now_secs(),
            positions,
            unavailable,
        }
    }

    pub fn plan(&self, snapshot: &LiquiditySnapshot) -> LiquidityPlan {
        plan(snapshot, &self.policy)
    }
}

/// Deterministic, pure rebalance planning.
///
/// For each asset the policy knows about, at most one class of action is
/// emitted:
/// 1. total below `min_operating` -> `TopUp`;
/// 2. total above `target_reserve` -> `Sweep`;
/// 3. otherwise -> `Move` when one venue exceeds the concentration cap.
///
/// This ordering avoids contradictory proposals (for example topping up while
/// also sweeping a surplus).
pub fn plan(snapshot: &LiquiditySnapshot, policy: &LiquidityPolicy) -> LiquidityPlan {
    let mut by_asset: BTreeMap<&str, Vec<&AssetPosition>> = BTreeMap::new();
    for position in &snapshot.positions {
        by_asset
            .entry(position.asset.as_str())
            .or_default()
            .push(position);
    }

    let mut assets: BTreeSet<String> = by_asset.keys().map(|a| (*a).to_string()).collect();
    assets.extend(policy.min_operating.keys().cloned());
    assets.extend(policy.target_reserve.keys().cloned());

    let mut plan = LiquidityPlan::default();
    for asset in assets {
        let positions = by_asset
            .get(asset.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if positions.is_empty() {
            plan.gaps.push(LiquidityGap {
                asset,
                reason: "no live source reported a balance".to_string(),
            });
            continue;
        }

        let total: u128 = positions.iter().map(|p| p.available).sum();
        let minimum = policy.min_operating.get(&asset).copied().unwrap_or(0);
        if total < minimum {
            let target = positions
                .iter()
                .min_by_key(|p| p.available)
                .expect("positions is non-empty");
            plan.proposals.push(RebalanceProposal {
                asset,
                action: ProposalAction::TopUp,
                from_venue: "external".to_string(),
                to_venue: target.venue.clone(),
                amount: minimum - total,
                reason: format!("total {total} is below the minimum operating balance {minimum}"),
            });
            continue;
        }

        if let Some(target) = policy.target_reserve.get(&asset).copied() {
            if total > target {
                let source = positions
                    .iter()
                    .max_by_key(|p| p.available)
                    .expect("positions is non-empty");
                plan.proposals.push(RebalanceProposal {
                    asset,
                    action: ProposalAction::Sweep,
                    from_venue: source.venue.clone(),
                    to_venue: "reserve".to_string(),
                    amount: total - target,
                    reason: format!("total {total} is above the target reserve {target}"),
                });
                continue;
            }
        }

        if policy.max_venue_concentration_bps > 0 && total > 0 {
            let cap = total.saturating_mul(policy.max_venue_concentration_bps as u128) / 10_000;
            for position in positions {
                if position.available <= cap {
                    continue;
                }
                let excess = position.available - cap;
                let receiver = positions
                    .iter()
                    .filter(|other| other.venue != position.venue)
                    .min_by_key(|other| other.available);
                match receiver {
                    Some(receiver) => plan.proposals.push(RebalanceProposal {
                        asset: asset.clone(),
                        action: ProposalAction::Move,
                        from_venue: position.venue.clone(),
                        to_venue: receiver.venue.clone(),
                        amount: excess,
                        reason: format!(
                            "{} holds {} bps of {asset}, above the {} bps cap",
                            position.venue,
                            share_bps(position.available, total),
                            policy.max_venue_concentration_bps
                        ),
                    }),
                    None => plan.gaps.push(LiquidityGap {
                        asset: asset.clone(),
                        reason: format!(
                            "{} is the only venue and exceeds the concentration cap; add a second venue",
                            position.venue
                        ),
                    }),
                }
            }
        }
    }

    plan
}

#[derive(Debug, Serialize)]
pub struct LiquidityResponse {
    /// `ok` when at least one position was read; `unconfigured` otherwise.
    pub status: &'static str,
    pub snapshot: LiquiditySnapshot,
    pub plan: LiquidityPlan,
}

pub async fn snapshot_handler(
    Extension(service): Extension<Arc<LiquidityService>>,
) -> Json<LiquidityResponse> {
    let snapshot = service.snapshot().await;
    let plan = service.plan(&snapshot);
    let status = if snapshot.positions.is_empty() {
        "unconfigured"
    } else {
        "ok"
    };
    Json(LiquidityResponse {
        status,
        snapshot,
        plan,
    })
}

fn policy_from_env() -> LiquidityPolicy {
    let Some(raw) = env_nonempty(LIQUIDITY_POLICY_ENV) else {
        return LiquidityPolicy::default();
    };
    match serde_json::from_str(&raw) {
        Ok(policy) => policy,
        Err(error) => {
            warn!(%error, "LIQUIDITY_POLICY_JSON is invalid; using the safe default");
            LiquidityPolicy::default()
        }
    }
}

fn share_bps(part: u128, total: u128) -> u128 {
    part.saturating_mul(10_000).checked_div(total).unwrap_or(0)
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn truthy(value: Option<String>) -> bool {
    matches!(
        value
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn position(asset: &str, venue: &str, available: u128) -> AssetPosition {
        AssetPosition {
            asset: asset.to_string(),
            venue: venue.to_string(),
            available,
            unit: "minor".to_string(),
            as_of: 1,
        }
    }

    fn snapshot(positions: Vec<AssetPosition>) -> LiquiditySnapshot {
        LiquiditySnapshot {
            as_of: 1,
            positions,
            unavailable: Vec::new(),
        }
    }

    fn policy(min: &[(&str, u128)], target: &[(&str, u128)], max_bps: u16) -> LiquidityPolicy {
        LiquidityPolicy {
            min_operating: min
                .iter()
                .map(|(asset, amount)| ((*asset).to_string(), *amount))
                .collect(),
            max_venue_concentration_bps: max_bps,
            target_reserve: target
                .iter()
                .map(|(asset, amount)| ((*asset).to_string(), *amount))
                .collect(),
        }
    }

    #[test]
    fn tops_up_when_total_is_below_the_minimum() {
        let plan = plan(
            &snapshot(vec![position("ZAR", "paystack", 50_000)]),
            &policy(&[("ZAR", 100_000)], &[], 8_000),
        );
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].action, ProposalAction::TopUp);
        assert_eq!(plan.proposals[0].amount, 50_000);
        assert_eq!(plan.proposals[0].from_venue, "external");
    }

    #[test]
    fn sweeps_when_total_is_above_the_target_reserve() {
        let plan = plan(
            &snapshot(vec![position("ZAR", "paystack", 200_000)]),
            &policy(&[("ZAR", 100_000)], &[("ZAR", 150_000)], 8_000),
        );
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].action, ProposalAction::Sweep);
        assert_eq!(plan.proposals[0].amount, 50_000);
        assert_eq!(plan.proposals[0].to_venue, "reserve");
    }

    #[test]
    fn moves_excess_above_the_concentration_cap() {
        let plan = plan(
            &snapshot(vec![
                position("ZAR", "paystack", 90_000),
                position("ZAR", "stitch", 10_000),
            ]),
            &policy(&[], &[], 8_000),
        );
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].action, ProposalAction::Move);
        assert_eq!(plan.proposals[0].from_venue, "paystack");
        assert_eq!(plan.proposals[0].to_venue, "stitch");
        assert_eq!(plan.proposals[0].amount, 10_000);
    }

    #[test]
    fn reports_a_gap_when_the_policy_names_an_asset_with_no_source() {
        let plan = plan(
            &snapshot(Vec::new()),
            &policy(&[("ZAR", 100_000)], &[], 8_000),
        );
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.gaps.len(), 1);
        assert_eq!(plan.gaps[0].asset, "ZAR");
    }

    #[test]
    fn a_single_venue_over_the_cap_is_a_gap_not_a_self_move() {
        let plan = plan(
            &snapshot(vec![position("ZAR", "paystack", 100_000)]),
            &policy(&[], &[], 8_000),
        );
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.gaps.len(), 1);
    }

    struct FakeSource {
        venue: &'static str,
        result: Result<Vec<AssetPosition>, String>,
    }

    #[async_trait]
    impl LiquiditySource for FakeSource {
        fn venue(&self) -> &'static str {
            self.venue
        }

        async fn positions(&self) -> Result<Vec<AssetPosition>, String> {
            self.result.clone()
        }
    }

    #[tokio::test]
    async fn snapshot_marks_a_failing_source_unavailable_and_keeps_other_positions() {
        let service = LiquidityService {
            sources: vec![
                Box::new(FakeSource {
                    venue: "paystack",
                    result: Ok(vec![position("ZAR", "paystack", 1_000)]),
                }),
                Box::new(FakeSource {
                    venue: "lightning-nwc",
                    result: Err("wallet offline".to_string()),
                }),
            ],
            policy: LiquidityPolicy::default(),
        };
        let snapshot = service.snapshot().await;
        assert_eq!(snapshot.positions.len(), 1);
        assert!(snapshot
            .unavailable
            .iter()
            .any(|entry| entry.venue == "lightning-nwc" && entry.reason == "wallet offline"));
        assert!(snapshot
            .unavailable
            .iter()
            .any(|entry| entry.venue == "bitcoin-core"));
    }

    #[tokio::test]
    async fn paystack_balance_source_parses_subunit_balances() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/balance"))
            .and(header("authorization", "Bearer sk_test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "status": true,
                "data": [
                    {"currency": "ZAR", "balance": 123456},
                    {"currency": "NGN", "balance": 789}
                ]
            })))
            .mount(&server)
            .await;

        let source = PaystackBalanceSource::new("sk_test", server.uri());
        let positions = source.positions().await.expect("balance parses");
        assert_eq!(positions.len(), 2);
        assert_eq!(positions[0].asset, "ZAR");
        assert_eq!(positions[0].available, 123456);
        assert_eq!(positions[0].unit, "minor");
        assert_eq!(positions[1].asset, "NGN");
    }

    #[tokio::test]
    async fn paystack_balance_source_rejects_http_errors() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/balance"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({"status": false})))
            .mount(&server)
            .await;

        let source = PaystackBalanceSource::new("bad", server.uri());
        let error = source.positions().await.expect_err("401 must fail closed");
        assert!(error.contains("401"));
    }

    #[tokio::test]
    async fn paystack_balance_source_rejects_a_false_status_envelope() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/balance"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "status": false,
                "data": []
            })))
            .mount(&server)
            .await;

        let source = PaystackBalanceSource::new("sk_test", server.uri());
        assert!(source.positions().await.is_err());
    }
}
