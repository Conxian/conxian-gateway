// The OpenAPI document is one deeply nested `json!` literal; the default macro
// recursion limit is too low for its current depth.
#![recursion_limit = "256"]

#[cfg(all(feature = "mock-integrations", not(any(debug_assertions, test))))]
compile_error!("feature `mock-integrations` must not be enabled in release builds");

pub mod a2p;
pub mod admin;
pub mod audit;
pub mod auth;
pub mod billing;
pub mod billing_state;
pub mod billing_strike;
pub mod camt;
pub mod capabilities;
pub mod contribution_ledger;
pub mod contribution_store;
pub mod counters;
pub mod credit_ledger;
pub mod db_config;
pub mod device;
pub mod discovery;
pub mod facilitator;
pub mod fiat;
pub mod handlers;
pub mod l402;
pub mod l402_lightning;
pub mod lightning;
pub mod liquidity;
pub mod liquidity_lease;
pub mod m2m_auth;
pub mod mempool_telemetry;
pub mod metered_charge_store;
pub mod metered_invoice;
pub mod metered_usage_store;
pub mod middleware;
pub mod modules;
pub mod mor_webhook;
pub mod mor_webhook_store;
pub mod nostr;
pub mod nwc_backend;
pub mod onboarding;
pub mod onboarding_store;
pub mod payfast;
pub mod payfast_claim_store;
pub mod payment_control;
pub mod paystack_checkout;
pub mod paystack_claim_store;
pub mod protocol_fee;
pub mod rate_limit;
pub mod route_registry;
pub mod routes;
pub mod rpc_catalog;
pub mod sentinel;
pub mod shadow_observation;
pub mod tenant;
pub mod tenant_customer_store;
pub mod usage_meter;
pub mod world_id;

pub use counters::RequestCounters;
pub use routes::{configure_routes, init_managed_store};

use crate::a2p::A2pRouter;
use crate::fiat::FiatRouter;
use crate::lightning::{LightningAdapter, ProductionLightningBackend, SimulatedLightningBackend};
use conxian_compliance::{IdentityManager, UniversalVerifier, ZkcVerifier};
use conxian_core::{Persistence, SettlementProposal, SharedState};
pub use conxian_engine::stacks::alex::AlexClient;
use conxian_engine::stacks::alex::AlexPreparationService;
pub use conxian_engine::stacks::venue::{VenueQuoteClient, VenueSwapRequest};
use conxian_engine::BitcoinCoreShadowObserver;
pub use conxian_engine::RedisCoordinator;
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::RwLock;

/// Global application state for the Conxian Gateway API.
#[derive(Clone)]
pub struct AppState {
    pub shared: SharedState,
    /// Lock-free request and verification counters. Kept out of `shared` so the
    /// request middleware never contends for the state write lock.
    pub counters: Arc<RequestCounters>,
    /// Persistence backend containing the Gateway-owned tracked mempool state.
    /// This is optional for lightweight API test harnesses; production wiring
    /// supplies the same backend used by the listeners and orchestrator.
    pub persistence: Option<Arc<dyn Persistence>>,
    /// Optional, explicitly enabled read-only observer for the configured
    /// configured Bitcoin Core endpoint. It is not used by routing or fee decisions.
    pub bitcoin_core_shadow_observer: Option<Arc<dyn BitcoinCoreShadowObserver>>,
    pub fiat: Arc<FiatRouter>,
    /// Tenant IDs allowed to use the shared fiat adapters. Empty denies all.
    pub fiat_allowed_tenants: Vec<String>,
    pub a2p: Option<Arc<A2pRouter>>,
    pub identity: Arc<IdentityManager>,
    pub compliance: Arc<ZkcVerifier>,
    pub verifier: Arc<UniversalVerifier>,
    pub alex: Arc<dyn AlexClient>,
    pub alex_preparer: Arc<AlexPreparationService>,
    /// Venue-neutral preparer for Bitflow, the second registered venue. Ships
    /// disabled: no manifest, no configured quote endpoint.
    pub bitflow_preparer: Arc<conxian_engine::stacks::venue::VenuePreparationService>,
    pub multi_chain: std::collections::HashMap<String, Arc<dyn conxian_core::ChainAdapter>>,
    pub lightning: Arc<LightningAdapter>,
    pub fiat_webhook_secret: String,
    pub settlement_ingress_secret: String,
    pub settlement_log: Arc<RwLock<VecDeque<SettlementProposal>>>,
    pub offline_queue: Arc<dyn conxian_core::OfflineQueue>,
    pub coordinator: Option<Arc<RedisCoordinator>>,
}

pub fn new_lightning_adapter() -> Arc<LightningAdapter> {
    Arc::new(LightningAdapter::new(Arc::new(SimulatedLightningBackend)))
}

pub fn new_production_lightning_adapter() -> Arc<LightningAdapter> {
    Arc::new(LightningAdapter::new(Arc::new(ProductionLightningBackend)))
}

/// Select the production Lightning adapter from the environment.
///
/// When `NWC_URI` holds a valid `nostr+walletconnect://` URI the real
/// [`crate::nwc_backend::NwcLightningBackend`] is selected; otherwise the
/// fail-closed production backend. Selection never panics: a malformed or absent
/// URI logs a warning and keeps the fail-closed backend.
///
/// The x402 rail uses the **server-issues → client-pays → server-verifies**
/// flow (`issue_challenge` / `verify_challenge`): the server issues the invoice
/// with `make_invoice`, and verifies settlement with `lookup_invoice`. It never
/// pays a client-supplied invoice, so enabling NWC no longer enables the
/// inverted fund-drain path (#874).
fn new_lightning_adapter_for_nwc_uri(nwc_uri: Option<&str>) -> Arc<LightningAdapter> {
    match nwc_connection_from_uri(nwc_uri) {
        Some(connection) => {
            tracing::info!(
                relays = connection.relay_list().len(),
                "Lightning settlement backend: NWC (Nostr Wallet Connect)"
            );
            Arc::new(LightningAdapter::new(Arc::new(
                crate::nwc_backend::NwcLightningBackend::new(connection),
            )))
        }
        None => {
            tracing::info!("Lightning settlement backend: fail-closed default (NWC_URI unset)");
            new_production_lightning_adapter()
        }
    }
}

/// Parse an `NWC_URI` value into a connection when it is a valid
/// `nostr+walletconnect://` URI. Absent, blank, or malformed values return
/// `None` so the caller keeps the fail-closed backend. Kept separate from the
/// adapter builder so the selector is unit-testable without opening a relay.
fn nwc_connection_from_uri(nwc_uri: Option<&str>) -> Option<crate::nostr::NwcConnection> {
    let uri = nwc_uri.map(str::trim).filter(|uri| !uri.is_empty())?;
    match crate::nostr::NwcConnection::parse_uri(uri) {
        Ok(connection) => Some(connection),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "NWC_URI is set but invalid; using the fail-closed Lightning backend"
            );
            None
        }
    }
}

/// Build the Lightning settlement adapter from the environment. `NWC_URI` (when
/// valid) selects the NWC backend; its value is never logged.
pub fn new_lightning_adapter_from_env() -> Arc<LightningAdapter> {
    let nwc_uri = std::env::var("NWC_URI").ok();
    new_lightning_adapter_for_nwc_uri(nwc_uri.as_deref())
}

/// How many proposals the in-memory window keeps, and how many are restored.
pub const SETTLEMENT_LOG_MAX_ENTRIES: usize = 1000;

/// Append-only settlement log. Set `SETTLEMENT_LOG_PATH` to a durable volume in
/// production; the default is the working directory.
pub fn settlement_log_path() -> std::path::PathBuf {
    std::env::var("SETTLEMENT_LOG_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("settlement_log.jsonl"))
}

/// Read the last `max_entries` values from a JSON-lines file. Unreadable lines
/// are skipped with a warning rather than aborting the restore.
pub fn load_json_lines<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    max_entries: usize,
) -> VecDeque<T> {
    let mut items = VecDeque::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return items;
    };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<T>(line) {
            Ok(value) => {
                items.push_back(value);
                if items.len() > max_entries {
                    items.pop_front();
                }
            }
            Err(error) => tracing::warn!(%error, "skipping unreadable settlement log line"),
        }
    }
    items
}

/// Append one value as a JSON line and flush it to the platform.
pub fn append_json_line<T: serde::Serialize>(
    path: &std::path::Path,
    value: &T,
) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut line = serde_json::to_string(value).map_err(std::io::Error::other)?;
    line.push('\n');

    // A power loss can leave a half-written final line. Start a new line before
    // appending so the torn record does not swallow the next one.
    let torn_tail = match std::fs::metadata(path) {
        Ok(meta) if meta.len() > 0 => {
            let mut existing = std::fs::File::open(path)?;
            existing.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1];
            existing.read_exact(&mut last)?;
            last[0] != b'\n'
        }
        _ => false,
    };

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if torn_tail {
        file.write_all(b"\n")?;
    }
    file.write_all(line.as_bytes())?;
    file.sync_data()
}

/// A caller that cannot persist a proposal must not acknowledge it.
pub fn append_settlement(
    path: &std::path::Path,
    proposal: &SettlementProposal,
) -> std::io::Result<()> {
    append_json_line(path, proposal)
}

pub fn load_settlement_log(
    path: &std::path::Path,
    max_entries: usize,
) -> VecDeque<SettlementProposal> {
    load_json_lines(path, max_entries)
}

pub fn new_settlement_log() -> Arc<RwLock<VecDeque<SettlementProposal>>> {
    let path = settlement_log_path();
    let log = load_settlement_log(&path, SETTLEMENT_LOG_MAX_ENTRIES);
    if !log.is_empty() {
        tracing::info!(
            path = %path.display(),
            restored = log.len(),
            "restored settlement log"
        );
    }
    Arc::new(RwLock::new(log))
}

pub fn new_offline_queue(key: [u8; 32]) -> Arc<dyn conxian_core::OfflineQueue> {
    Arc::new(
        conxian_core::persistence::EncryptedOfflineQueue::new("offline_queue.db", key)
            .expect("Failed to init offline queue"),
    )
}

#[cfg(test)]
mod l402_nwc_activation_tests {
    use super::*;
    use crate::lightning::LightningAdapterError;

    #[tokio::test]
    async fn invalid_nwc_uri_keeps_l402_fail_closed() {
        // A malformed URI falls back to the fail-closed production backend, so a
        // protected route cannot issue an invoice (and therefore cannot settle).
        let adapter = new_lightning_adapter_for_nwc_uri(Some("nostr+walletconnect://configured"));
        assert!(matches!(
            adapter.issue_challenge("/settle", 1_000, 900).await,
            Err(LightningAdapterError::BackendUnavailable)
        ));
    }

    #[tokio::test]
    async fn unset_nwc_uri_keeps_l402_fail_closed() {
        let adapter = new_lightning_adapter_for_nwc_uri(None);
        assert!(matches!(
            adapter.issue_challenge("/settle", 1_000, 900).await,
            Err(LightningAdapterError::BackendUnavailable)
        ));
    }

    #[test]
    fn valid_nwc_uri_selects_nwc_backend() {
        // A well-formed URI must select the NWC backend, i.e. the selector
        // returns a connection. Uses non-credential test values: `parse_uri`
        // only requires the pubkey/relay/secret fields to be present.
        let uri = "nostr+walletconnect://test-pubkey\
?relay=wss%3A%2F%2Frelay.damus.io\
&secret=unit-test-secret-not-a-credential";
        let connection =
            nwc_connection_from_uri(Some(uri)).expect("well-formed NWC URI selects NWC");
        assert_eq!(connection.pubkey, "test-pubkey");
        assert!(connection.relay.contains("relay.damus.io"));
    }

    #[test]
    fn malformed_or_blank_nwc_uri_is_not_selected() {
        assert!(nwc_connection_from_uri(Some("nostr+walletconnect://configured")).is_none());
        assert!(nwc_connection_from_uri(Some("   ")).is_none());
        assert!(nwc_connection_from_uri(None).is_none());
    }
}

#[cfg(test)]
mod settlement_log_tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Row {
        id: String,
        amount: u64,
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "conxian-settlement-log-{tag}-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn appended_rows_are_restored_in_order() {
        let path = temp_path("roundtrip");
        for i in 0..3 {
            append_json_line(
                &path,
                &Row {
                    id: format!("prop-{i}"),
                    amount: i,
                },
            )
            .expect("append");
        }
        let rows: VecDeque<Row> = load_json_lines(&path, 100);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, "prop-0");
        assert_eq!(rows[2].amount, 2);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_window_keeps_the_newest_entries() {
        let path = temp_path("cap");
        for i in 0..5 {
            append_json_line(
                &path,
                &Row {
                    id: format!("prop-{i}"),
                    amount: i,
                },
            )
            .expect("append");
        }
        let rows: VecDeque<Row> = load_json_lines(&path, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "prop-3");
        assert_eq!(rows[1].id, "prop-4");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_truncated_line_does_not_lose_the_rest() {
        let path = temp_path("torn");
        append_json_line(
            &path,
            &Row {
                id: "ok-1".into(),
                amount: 1,
            },
        )
        .expect("append");
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .expect("open");
            f.write_all(b"{\"id\":\"torn\"").expect("torn write");
        }
        append_json_line(
            &path,
            &Row {
                id: "ok-2".into(),
                amount: 2,
            },
        )
        .expect("append");
        let rows: VecDeque<Row> = load_json_lines(&path, 100);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].id, "ok-2");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_missing_file_restores_empty_and_an_unwritable_path_errors() {
        let missing = temp_path("missing");
        let rows: VecDeque<Row> = load_json_lines(&missing, 10);
        assert!(rows.is_empty());

        let unwritable = std::path::PathBuf::from("/proc/definitely-not-writable/log.jsonl");
        assert!(append_json_line(
            &unwritable,
            &Row {
                id: "x".into(),
                amount: 0
            }
        )
        .is_err());
    }
}
