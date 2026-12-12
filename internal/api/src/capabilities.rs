//! Discovery of registrations in this process, without inferring live support.
use crate::tenant::TenantContext;
use crate::AppState;
use axum::{extract::State, http::header, Extension, Json};
use lib_conxian_core::capability::CHAIN_TAXONOMY_VERSION;
use lib_conxian_core::control_model::{chain_family_for, Chain, ALL_CHAINS};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Capability ids that are always mounted regardless of the runtime chain map.
/// `dlc` is the settlement-rail capability served at `POST /api/v1/dlc/cet`.
const ALWAYS_ON_CAPABILITIES: &[&str] = &["dlc"];

/// Read-only account-chain adapters: they observe a height/slot only. They
/// must not be advertised as `route` or `prepare` until a real signing and
/// settlement path exists.
const OBSERVE_ONLY_ADAPTERS: &[&str] = &[
    "ethereum", "base", "arbitrum", "optimism", "polygon", "bob", "hemi", "bitlayer", "merlin",
    "bsquared", "solana",
];

/// A live health observation for one adapter: the chain answered a bounded
/// `get_latest_height` probe with a positive height. This is real, observed
/// health (not inferred from registration); it qualifies only the `observe`
/// operation and never implies production support (Gateway #1117).
#[derive(Debug, Clone, Serialize)]
pub struct AdapterHealth {
    pub height: u64,
    pub observed_at: i64,
    /// A bounded `prepare` round-trip succeeded; qualifies `prepare` only.
    pub prepare_ok: bool,
}

/// Structural evidence for one advertised capability. Every field is
/// `not_evidenced` unless a producer has recorded independent evidence; the
/// manifest never infers support from registration alone (Gateway #526).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CapabilityEvidence {
    pub api: &'static str,
    pub implementation: &'static str,
    pub integration: &'static str,
    pub independent_review: &'static str,
    pub production_support: &'static str,
    /// Non-authoritative references a consumer must resolve itself.
    pub references: Vec<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct AdapterRegistration {
    pub adapter_id: String,
    pub runtime_state: &'static str,
    pub health: &'static str,
    pub production_support: &'static str,
    pub qualified_operations: Vec<String>,
    /// Operation classes this adapter can perform, classified against the
    /// gateway `ChainAdapter` surface. Adapters with no Core taxonomy binding
    /// are reported `unavailable` rather than inferred as routable.
    pub operation_classes: Vec<String>,
    /// Bound Core taxonomy identity, when the adapter id maps to a known chain.
    pub chain: Option<String>,
    pub family: Option<String>,
    /// Settlement finality class of the bound chain, when one exists. A chain
    /// with no taxonomy binding carries no finality claim.
    pub finality: Option<String>,
    /// Live-observed chain height, when a bounded health probe succeeded.
    pub observed_height: Option<u64>,
    /// Unix timestamp of the most recent successful health observation.
    pub observed_at: Option<i64>,
    /// Structural evidence; never a live-support or custody claim.
    pub evidence: CapabilityEvidence,
    /// This gateway surface never takes custody of user funds.
    pub no_custody: bool,
}

#[derive(Debug, Serialize)]
pub struct AdapterDiscoveryManifest {
    pub schema_version: u32,
    pub manifest_kind: &'static str,
    pub repository: &'static str,
    pub version: &'static str,
    pub trust_root: &'static str,
    pub scope: &'static str,
    pub native_conxian_token: bool,
    pub source: &'static str,
    /// Version of the Core chain taxonomy this manifest is bound to.
    pub taxonomy_version: &'static str,
    pub adapters: Vec<AdapterRegistration>,
}

/// Render an enum's `snake_case` serde name (the wire identity), if any.
fn snake(value: &impl serde::Serialize) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
}

/// Resolve a runtime adapter id to a Core taxonomy chain, when one exists.
fn chain_for_adapter_id(adapter_id: &str) -> Option<Chain> {
    ALL_CHAINS
        .iter()
        .find(|chain| snake(chain).as_deref() == Some(adapter_id))
        .cloned()
}

/// Classify an adapter's operation classes without inferring live support.
fn classify(adapter_id: &str) -> (Vec<String>, Option<String>, Option<String>) {
    if ALWAYS_ON_CAPABILITIES.contains(&adapter_id) {
        // `dlc` is a settlement-rail capability: it prepares/signs a CET via the
        // adaptor-signature path but does not observe or route a chain.
        return (vec!["delegated_execute".to_string()], None, None);
    }
    match chain_for_adapter_id(adapter_id) {
        Some(chain) => {
            let family = chain_family_for(&chain);
            let operation_classes = if OBSERVE_ONLY_ADAPTERS.contains(&adapter_id) {
                vec!["observe".to_string()]
            } else {
                vec![
                    "observe".to_string(),
                    "route".to_string(),
                    "prepare".to_string(),
                ]
            };
            (operation_classes, snake(&chain), snake(&family))
        }
        None => (vec!["unavailable".to_string()], None, None),
    }
}

/// Structural evidence with every producer fact unclaimed. Registration and a
/// mounted route are not API/implementation/integration/review evidence, so all
/// fields stay `not_evidenced`; a consumer must resolve its own evidence.
fn unclaimed_evidence() -> CapabilityEvidence {
    CapabilityEvidence {
        api: "not_evidenced",
        implementation: "not_evidenced",
        integration: "not_evidenced",
        independent_review: "not_evidenced",
        production_support: "not_evidenced",
        references: vec!["GET /api/v1/capabilities".to_string()],
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Evidence recorded by a live health probe: the chain API, implementation and
/// integration are observed working, but independent review and production
/// support remain unclaimed.
fn observed_evidence(height: u64) -> CapabilityEvidence {
    CapabilityEvidence {
        api: "evidenced",
        implementation: "evidenced",
        integration: "evidenced",
        independent_review: "not_evidenced",
        production_support: "not_evidenced",
        references: vec![format!("observed height {height} via chain RPC")],
    }
}

pub fn discover_registered_adapters(
    ids: impl IntoIterator<Item = String>,
) -> AdapterDiscoveryManifest {
    discover_registered_adapters_with_observations(ids, &HashMap::new())
}

/// The registration manifest with live health observations folded in. An adapter
/// is `observed` only when a bounded `get_latest_height` probe returned a
/// positive height; it qualifies `observe` and records API/implementation/
/// integration evidence, but never production support (Gateway #1117).
pub fn discover_registered_adapters_with_observations(
    ids: impl IntoIterator<Item = String>,
    observations: &HashMap<String, AdapterHealth>,
) -> AdapterDiscoveryManifest {
    AdapterDiscoveryManifest {
        schema_version: 1,
        manifest_kind: "adapter_registration",
        repository: "Conxian/conxian-gateway",
        version: env!("CARGO_PKG_VERSION"),
        trust_root: "bitcoin-l1",
        scope: "universal-chain",
        native_conxian_token: false,
        source: "runtime-adapter-map",
        taxonomy_version: CHAIN_TAXONOMY_VERSION,
        adapters: ids
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|adapter_id| {
                let (operation_classes, chain, family) = classify(&adapter_id);
                let observed = observations.get(&adapter_id);
                let (health, qualified_operations, evidence, observed_height, observed_at) =
                    match observed {
                        Some(obs) => {
                            let mut qualified = vec!["observe".to_string()];
                            if obs.prepare_ok {
                                qualified.push("prepare".to_string());
                            }
                            (
                                "observed",
                                qualified,
                                observed_evidence(obs.height),
                                Some(obs.height),
                                Some(obs.observed_at),
                            )
                        }
                        None => ("not-observed", Vec::new(), unclaimed_evidence(), None, None),
                    };
                AdapterRegistration {
                    adapter_id,
                    runtime_state: "registered",
                    health,
                    production_support: "not-evidenced",
                    qualified_operations,
                    operation_classes,
                    chain,
                    family,
                    // No producer binds a chain to a settlement finality class
                    // yet; the manifest reports the absence explicitly instead of
                    // inferring one from the chain family (Gateway #526).
                    finality: None,
                    observed_height,
                    observed_at,
                    evidence,
                    no_custody: true,
                }
            })
            .collect(),
    }
}

/// The capability ids advertised by the gateway: the runtime chain adapters plus
/// the always-mounted settlement-rail capabilities.
pub fn advertised_capability_ids(
    chain_ids: impl IntoIterator<Item = String>,
) -> impl Iterator<Item = String> {
    chain_ids.into_iter().chain(
        ALWAYS_ON_CAPABILITIES
            .iter()
            .map(|capability| capability.to_string()),
    )
}

pub async fn get_capabilities(State(state): State<AppState>) -> impl axum::response::IntoResponse {
    // Observe each registered adapter's live height in parallel, bounded by a
    // short timeout. Only a positive height counts (an adapter's own "RPC
    // unreachable" fallback returns 0). The observation qualifies `observe`
    // only; it never infers production support (Gateway #1117).
    let mut probes = tokio::task::JoinSet::new();
    for (id, adapter) in state.multi_chain.iter() {
        let id = id.clone();
        let adapter = adapter.clone();
        probes.spawn(async move {
            let result =
                tokio::time::timeout(Duration::from_secs(8), adapter.get_latest_height()).await;
            (id, result)
        });
    }
    let mut observations = HashMap::new();
    while let Some(joined) = probes.join_next().await {
        if let Ok((id, Ok(Ok(height)))) = joined {
            if height > 0 {
                observations.insert(
                    id,
                    AdapterHealth {
                        height,
                        observed_at: now_unix(),
                        prepare_ok: false,
                    },
                );
            }
        }
    }

    // Prepare probe (pilot lane, Gateway #1132): rootstock is the only adapter
    // with a real EVM prepare round-trip. A bounded, deterministic unsigned
    // prepare against the live RSK read path qualifies `prepare`; it never
    // implies signing or settle.
    if let Some(adapter) = state.multi_chain.get("rootstock") {
        let adapter = adapter.clone();
        let prepare_ok = tokio::time::timeout(
            Duration::from_secs(8),
            adapter.prepare_unsigned_transaction(json!({
                "from": "0x0000000000000000000000000000000000000000",
                "to": "0x0000000000000000000000000000000000000000",
                "value": "0x0",
                "data": "0x",
            })),
        )
        .await
        .map(|r| {
            r.map(|v| v.get("status").and_then(|s| s.as_str()) == Some("prepared"))
                .unwrap_or(false)
        })
        .unwrap_or(false);
        if prepare_ok {
            if let Some(obs) = observations.get_mut("rootstock") {
                obs.prepare_ok = true;
            }
        }
    }

    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(discover_registered_adapters_with_observations(
            advertised_capability_ids(state.multi_chain.keys().cloned()),
            &observations,
        )),
    )
}

/// Discovery document served at the bare `/api/v1/agent` root. The signup flow
/// advertises this path, so it must resolve instead of returning 404
/// (gateway#2315). Kept pure so the shape is unit-testable.
fn agent_root_document(tenant_id: &str) -> serde_json::Value {
    json!({
        "service": "conxian-gateway",
        "version": conxian_core::VERSION,
        "tenant": tenant_id,
        "endpoints": {
            "capabilities": "/api/v1/agent/capabilities",
            "chains": "/api/v1/agent/chains",
            "settle": "/api/v1/agent/settle",
            "propose": "/api/v1/agent/propose",
            "verify": "/api/v1/agent/verify",
        }
    })
}

/// Bare `/api/v1/agent` root for an authenticated managed tenant. Mounted behind
/// `managed_auth_middleware`, so the tenant id comes from the verified key rather
/// than the untrusted `?tenant=` query string.
pub async fn get_agent_root(
    Extension(ctx): Extension<TenantContext>,
) -> impl axum::response::IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(agent_root_document(&ctx.tenant_id)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_root_document_names_tenant_and_subresources() {
        let doc = agent_root_document("t_abc");
        assert_eq!(doc["tenant"], "t_abc");
        assert_eq!(doc["service"], "conxian-gateway");
        for path in [
            "/api/v1/agent/capabilities",
            "/api/v1/agent/chains",
            "/api/v1/agent/settle",
            "/api/v1/agent/propose",
            "/api/v1/agent/verify",
        ] {
            assert!(
                doc["endpoints"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|v| v == path),
                "endpoints must link {path}"
            );
        }
    }

    #[test]
    fn discovery_is_sorted_deduplicated_and_never_infers_qualification() {
        let manifest = discover_registered_adapters(["evm", "bitcoin", "evm"].map(String::from));
        assert_eq!(
            manifest
                .adapters
                .iter()
                .map(|a| a.adapter_id.as_str())
                .collect::<Vec<_>>(),
            ["bitcoin", "evm"]
        );
        assert!(manifest.adapters.iter().all(|a| a.health == "not-observed"
            && a.production_support == "not-evidenced"
            && a.qualified_operations.is_empty()));
    }

    #[test]
    fn an_empty_runtime_does_not_gain_registry_support() {
        assert!(discover_registered_adapters(Vec::new()).adapters.is_empty());
    }

    #[test]
    fn dlc_capability_is_always_advertised_and_sorted() {
        let manifest = discover_registered_adapters(advertised_capability_ids(
            ["evm", "bitcoin"].map(String::from),
        ));
        assert_eq!(
            manifest
                .adapters
                .iter()
                .map(|a| a.adapter_id.as_str())
                .collect::<Vec<_>>(),
            ["bitcoin", "dlc", "evm"]
        );
        // Even with no runtime chains, the dlc capability is still advertised.
        let manifest = discover_registered_adapters(advertised_capability_ids(Vec::new()));
        assert_eq!(
            manifest
                .adapters
                .iter()
                .map(|a| a.adapter_id.as_str())
                .collect::<Vec<_>>(),
            ["dlc"]
        );
    }

    #[test]
    fn manifest_is_bound_to_the_core_taxonomy_version() {
        let manifest = discover_registered_adapters(Vec::new());
        assert_eq!(manifest.taxonomy_version, CHAIN_TAXONOMY_VERSION);
    }

    #[test]
    fn known_chain_adapter_is_bound_to_taxonomy_with_operation_classes() {
        let manifest = discover_registered_adapters(["citrea", "babylon"].map(String::from));
        let citrea = manifest
            .adapters
            .iter()
            .find(|a| a.adapter_id == "citrea")
            .expect("citrea present");
        assert_eq!(citrea.chain.as_deref(), Some("citrea"));
        assert!(citrea.family.is_some());
        assert_eq!(citrea.operation_classes, ["observe", "route", "prepare"]);
    }

    #[test]
    fn unmapped_adapter_is_unavailable_not_routable() {
        // `bitvm3` has no Core taxonomy binding; it must not be inferred routable.
        let manifest = discover_registered_adapters(["bitvm3"].map(String::from));
        let adapter = &manifest.adapters[0];
        assert_eq!(adapter.operation_classes, ["unavailable"]);
        assert!(adapter.chain.is_none());
        assert!(adapter.family.is_none());
    }

    #[test]
    fn dlc_is_delegated_execute_only() {
        let manifest = discover_registered_adapters(["dlc"].map(String::from));
        assert_eq!(
            manifest.adapters[0].operation_classes,
            ["delegated_execute"]
        );
        assert!(manifest.adapters[0].chain.is_none());
    }

    #[test]
    fn registration_never_claims_evidence_or_finality() {
        // Gateway #526: registration is not evidence. Every adapter reports
        // unclaimed structural evidence and no finality claim, and no_custody is
        // explicit, regardless of whether the chain maps to the Core taxonomy.
        let manifest =
            discover_registered_adapters(["bitcoin", "citrea", "bitvm3", "dlc"].map(String::from));
        for adapter in &manifest.adapters {
            assert_eq!(adapter.evidence.api, "not_evidenced");
            assert_eq!(adapter.evidence.implementation, "not_evidenced");
            assert_eq!(adapter.evidence.integration, "not_evidenced");
            assert_eq!(adapter.evidence.independent_review, "not_evidenced");
            assert_eq!(adapter.evidence.production_support, "not_evidenced");
            assert!(adapter.finality.is_none());
            assert!(adapter.no_custody);
        }
    }

    #[test]
    fn taxonomy_bound_adapter_reports_family_but_no_finality_claim() {
        let manifest = discover_registered_adapters(["citrea"].map(String::from));
        let citrea = &manifest.adapters[0];
        assert_eq!(citrea.chain.as_deref(), Some("citrea"));
        assert!(citrea.family.is_some());
        // No producer binds finality yet; absence is explicit, not inferred.
        assert!(citrea.finality.is_none());
    }

    #[test]
    fn observed_adapter_qualifies_observe_but_never_production_support() {
        // Gateway #1117: a live health observation qualifies `observe` and
        // records API/implementation/integration evidence, but production
        // support and independent review stay unclaimed.
        let mut observations = HashMap::new();
        observations.insert(
            "rootstock".to_string(),
            AdapterHealth {
                height: 9_500_000,
                observed_at: 1_700_000_000,
                prepare_ok: false,
            },
        );
        let manifest = discover_registered_adapters_with_observations(
            ["rootstock", "bitvm3"].map(String::from),
            &observations,
        );
        let rootstock = manifest
            .adapters
            .iter()
            .find(|a| a.adapter_id == "rootstock")
            .expect("rootstock present");
        assert_eq!(rootstock.health, "observed");
        assert_eq!(rootstock.qualified_operations, ["observe"]);
        assert_eq!(rootstock.observed_height, Some(9_500_000));
        assert_eq!(rootstock.observed_at, Some(1_700_000_000));
        assert_eq!(rootstock.evidence.api, "evidenced");
        assert_eq!(rootstock.evidence.implementation, "evidenced");
        assert_eq!(rootstock.evidence.integration, "evidenced");
        assert_eq!(rootstock.evidence.independent_review, "not_evidenced");
        assert_eq!(rootstock.evidence.production_support, "not_evidenced");
        // Observe is not production support.
        assert_eq!(rootstock.production_support, "not-evidenced");

        // An unobserved adapter stays registered-only.
        let bitvm3 = manifest
            .adapters
            .iter()
            .find(|a| a.adapter_id == "bitvm3")
            .expect("bitvm3 present");
        assert_eq!(bitvm3.health, "not-observed");
        assert!(bitvm3.qualified_operations.is_empty());
        assert_eq!(bitvm3.observed_height, None);
    }

    #[test]
    fn observed_adapter_with_prepare_round_trip_qualifies_prepare() {
        // Gateway #1132: a bounded prepare round-trip qualifies `prepare` in
        // addition to `observe`, but never implies signing or settle.
        let mut observations = HashMap::new();
        observations.insert(
            "rootstock".to_string(),
            AdapterHealth {
                height: 9_500_000,
                observed_at: 1_700_000_000,
                prepare_ok: true,
            },
        );
        let manifest = discover_registered_adapters_with_observations(
            ["rootstock"].map(String::from),
            &observations,
        );
        let rootstock = &manifest.adapters[0];
        assert_eq!(rootstock.health, "observed");
        assert_eq!(rootstock.qualified_operations, ["observe", "prepare"]);
        assert_eq!(rootstock.production_support, "not-evidenced");
    }

    #[test]
    fn observe_only_adapters_do_not_advertise_prepare() {
        for adapter_id in OBSERVE_ONLY_ADAPTERS {
            let (classes, chain, family) = classify(adapter_id);
            assert_eq!(classes, vec!["observe".to_string()], "{adapter_id}");
            assert!(chain.is_some(), "{adapter_id} has no chain binding");
            assert!(family.is_some(), "{adapter_id} has no family binding");
        }

        let (classes, _, _) = classify("rootstock");
        assert!(classes.contains(&"prepare".to_string()));
    }
}
