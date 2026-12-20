use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use conxian_api::a2p::A2pRouter;
use conxian_api::fiat::FiatRouter;
use conxian_api::lightning::{
    InvoiceSettlement, IssuedInvoice, LightningAdapter, LightningBackend, LightningBackendError,
    LightningSettlementRequest, LightningSettlementResponse,
};
use conxian_api::{configure_routes, new_lightning_adapter, new_settlement_log, AppState};
use conxian_compliance::zkc::{ATTESTATION_SIGNING_DOMAIN, TEE_DEVICE_ID_PREFIX};
use conxian_compliance::{CoreVerifier, IdentityManager, UniversalVerifier, ZkcVerifier};
use conxian_core::{
    Attestation, AttestationRequest, BitVmAttestation, ConxianJobCard, FeeBumpStrategy,
    GatewayState, JobCardSettlementRequest, MempoolTxStatus, Persistence, PersistentState,
    SharedState, TrackedMempoolTx, VersionedPersistentState, WorkIntent,
};
use conxian_engine::PapssAdapter;
use conxian_engine::{
    BitcoinCoreShadowObservation, BitcoinCoreShadowObserver, CoreBestBlockStats,
    CoreBlockchainInfo, CoreMempoolInfo, CoreNetworkInfo, DeploymentObservation,
    DeploymentObservationStatus, DeploymentSourceScope, FeeEstimateAvailability,
    FeeEstimateObservation, FeeRateUnit, ObservationAvailability, ObservationErrorCategory,
    ShadowObserverFailure, SourceObservation,
};
use hmac::KeyInit;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use secp256k1::{Keypair, Message, PublicKey, Secp256k1, SecretKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};
use tower::ServiceExt;

const TEST_TOKEN: &str = "test-token";
const TEST_FIAT_SECRET: &str = "fake";
const TEST_SETTLEMENT_SECRET: &str = "simulated";
const TEST_X402_PROOF: &str = "proof-test-123";

type HmacSha256 = Hmac<Sha256>;

struct StaticPersistence {
    state: PersistentState,
}

impl Persistence for StaticPersistence {
    fn load_versioned(&self) -> conxian_core::ConxianResult<VersionedPersistentState> {
        Ok(VersionedPersistentState {
            revision: 0,
            state: self.state.clone(),
        })
    }

    fn compare_and_swap(
        &self,
        expected_revision: u64,
        _new_state: &PersistentState,
    ) -> conxian_core::ConxianResult<VersionedPersistentState> {
        Err(conxian_core::ConxianError::PersistenceConflict {
            expected: expected_revision,
            actual: 0,
        })
    }
}

struct FailingPersistence;

impl Persistence for FailingPersistence {
    fn load_versioned(&self) -> conxian_core::ConxianResult<VersionedPersistentState> {
        Err(conxian_core::ConxianError::Internal(
            "backend-error-must-not-appear".to_string(),
        ))
    }

    fn compare_and_swap(
        &self,
        _expected_revision: u64,
        _new_state: &PersistentState,
    ) -> conxian_core::ConxianResult<VersionedPersistentState> {
        Err(conxian_core::ConxianError::Internal(
            "backend-error-must-not-appear".to_string(),
        ))
    }
}

struct StaticShadowObserver {
    result: Result<BitcoinCoreShadowObservation, ShadowObserverFailure>,
}

#[async_trait]
impl BitcoinCoreShadowObserver for StaticShadowObserver {
    async fn observe(&self) -> Result<BitcoinCoreShadowObservation, ShadowObserverFailure> {
        self.result.clone()
    }
}

fn setup_app(state: SharedState) -> axum::Router {
    setup_app_with_lightning_and_persistence(state, new_lightning_adapter(), None, None)
}

fn setup_app_with_lightning(state: SharedState, lightning: Arc<LightningAdapter>) -> axum::Router {
    setup_app_with_lightning_and_persistence(state, lightning, None, None)
}

fn setup_app_with_persistence(
    state: SharedState,
    persistence: Arc<dyn Persistence>,
) -> axum::Router {
    setup_app_with_lightning_and_persistence(
        state,
        new_lightning_adapter(),
        Some(persistence),
        None,
    )
}

fn setup_app_with_shadow_observer(
    state: SharedState,
    observer: Arc<dyn BitcoinCoreShadowObserver>,
) -> axum::Router {
    setup_app_with_lightning_and_persistence(state, new_lightning_adapter(), None, Some(observer))
}

fn setup_app_with_lightning_and_persistence(
    state: SharedState,
    lightning: Arc<LightningAdapter>,
    persistence: Option<Arc<dyn Persistence>>,
    bitcoin_core_shadow_observer: Option<Arc<dyn BitcoinCoreShadowObserver>>,
) -> axum::Router {
    let fiat = Arc::new(FiatRouter::from_enabled(
        Some(conxian_api::fiat::RampAdapter::new("ramp-key".to_string())),
        Some(conxian_api::fiat::StitchAdapter::new(
            "test-stitch-id".to_string(),
            "test-stitch-secret".to_string(),
        )),
        Some(conxian_api::fiat::OzowAdapter),
        Some(conxian_api::fiat::PapssAdapter),
        Some(conxian_api::fiat::AlchemyPayAdapter::new(
            "alchemy-id".to_string(),
        )),
        Some(conxian_api::fiat::BanxaAdapter),
    ));
    let a2p = Arc::new(A2pRouter::new(
        "sentinel_infobip".to_string(),
        "test-infobip".to_string(),
        "test-hmac".to_string(),
    ));
    let identity = Arc::new(IdentityManager::new());
    let compliance = Arc::new(ZkcVerifier::new());
    let alex = Arc::new(conxian_engine::stacks::alex::SimulatedAlexClient);
    let mut multi_chain: std::collections::HashMap<String, Arc<dyn conxian_core::ChainAdapter>> =
        std::collections::HashMap::new();
    multi_chain.insert(
        "liquid".to_string(),
        Arc::new(conxian_engine::LiquidAdapter::new(
            Arc::new(
                conxian_engine::BitcoinRpcClient::new("http://localhost:18843", "", "").unwrap(),
            ),
            "simulated".to_string(),
        )),
    );
    multi_chain.insert(
        "babylon".to_string(),
        Arc::new(conxian_engine::BabylonAdapter::new("simulated".to_string())),
    );
    multi_chain.insert(
        "bitvm".to_string(),
        Arc::new(conxian_engine::BitVmAdapter::new("simulated".to_string())),
    );
    multi_chain.insert(
        "bitvm3".to_string(),
        Arc::new(conxian_engine::BitVm3Adapter::new("simulated".to_string())),
    );
    multi_chain.insert(
        "rootstock".to_string(),
        Arc::new(conxian_engine::RootstockAdapter::new(
            "http://localhost:4444".to_string(),
            "simulated".to_string(),
        )),
    );
    let verifier = Arc::new(UniversalVerifier::new(
        compliance.clone() as Arc<dyn CoreVerifier>,
        multi_chain.clone(),
    ));

    struct SimulatedOfflineQueue {
        replay_claims: Mutex<HashSet<String>>,
    }

    impl conxian_core::OfflineQueue for SimulatedOfflineQueue {
        fn enqueue(&self, _r: &conxian_core::OfflineReceipt) -> conxian_core::ConxianResult<()> {
            Ok(())
        }
        fn dequeue_pending(
            &self,
        ) -> conxian_core::ConxianResult<Vec<conxian_core::OfflineReceipt>> {
            Ok(vec![])
        }
        fn mark_broadcasted(&self, _id: &str) -> conxian_core::ConxianResult<()> {
            Ok(())
        }

        fn claim_replay_key(
            &self,
            replay_key: &str,
            _ttl_seconds: u64,
        ) -> conxian_core::ConxianResult<bool> {
            let mut claims = self.replay_claims.lock().unwrap();
            Ok(claims.insert(replay_key.to_string()))
        }
    }
    let offline_queue = Arc::new(SimulatedOfflineQueue {
        replay_claims: Mutex::new(HashSet::new()),
    });

    let app_state = AppState {
        coordinator: None,
        shared: state,
        persistence,
        bitcoin_core_shadow_observer,
        fiat,
        fiat_allowed_tenants: vec!["tenant_test".to_string()],
        a2p: Some(a2p),
        identity,
        compliance,
        verifier,
        bitflow_preparer: Arc::new(
            conxian_engine::stacks::venue::VenuePreparationService::disabled(
                &conxian_core::bitflow_settlement::BITFLOW_VENUE_PROFILE,
                Arc::new(conxian_engine::stacks::bitflow::BitflowClient::disabled())
                    as Arc<dyn conxian_engine::stacks::venue::VenueQuoteClient>,
            ),
        ),
        alex_preparer: Arc::new(
            conxian_engine::stacks::alex::AlexPreparationService::disabled(alex.clone()),
        ),
        alex,
        multi_chain,
        lightning,
        fiat_webhook_secret: TEST_FIAT_SECRET.to_string(),
        settlement_ingress_secret: TEST_SETTLEMENT_SECRET.to_string(),
        settlement_log: new_settlement_log(),
        offline_queue,
    };

    configure_routes(
        app_state,
        TEST_TOKEN.to_string(),
        std::time::Instant::now(),
        None,
    )
}

fn observed<T>(data: T) -> SourceObservation<T> {
    SourceObservation {
        availability: ObservationAvailability::Observed,
        data: Some(data),
        error_category: None,
        observed_at_unix: 0,
    }
}

fn sample_shadow_observation() -> BitcoinCoreShadowObservation {
    let hash = "0000000000000000000000000000000000000000000000000000000000000001";
    BitcoinCoreShadowObservation {
        network_info: observed(CoreNetworkInfo { version: 310000 }),
        blockchain_info: observed(CoreBlockchainInfo {
            chain: "main".to_string(),
            tip_height: 900000,
            best_block_hash: hash.to_string(),
        }),
        fee_estimates: [
            FeeEstimateObservation {
                target_blocks: 2,
                unit: FeeRateUnit::SatPerVbyte,
                availability: FeeEstimateAvailability::Observed,
                fee_rate_sat_vb: Some(25.0),
                error_category: None,
                observed_at_unix: 0,
            },
            FeeEstimateObservation {
                target_blocks: 6,
                unit: FeeRateUnit::SatPerVbyte,
                availability: FeeEstimateAvailability::NoEstimate,
                fee_rate_sat_vb: None,
                error_category: None,
                observed_at_unix: 0,
            },
            FeeEstimateObservation {
                target_blocks: 12,
                unit: FeeRateUnit::SatPerVbyte,
                availability: FeeEstimateAvailability::Observed,
                fee_rate_sat_vb: Some(5.0),
                error_category: None,
                observed_at_unix: 0,
            },
        ],
        mempool_info: observed(CoreMempoolInfo {
            transaction_count: 1000,
            virtual_size_bytes: 2_000_000,
            memory_usage_bytes: 3_000_000,
            max_mempool_bytes: 300_000_000,
            mempool_min_fee_sat_vb: 1.0,
            min_relay_tx_fee_sat_vb: 1.0,
            unbroadcast_count: 0,
        }),
        best_block_stats: observed(CoreBestBlockStats {
            height: 900000,
            block_hash: hash.to_string(),
            transaction_count: 2500,
            total_fees_sat: 123456,
            total_weight: 3_999_000,
            min_fee_rate_sat_vb: 1.0,
            average_fee_rate_sat_vb: 4.5,
            max_fee_rate_sat_vb: 100.0,
            fee_rate_percentiles_sat_vb: [1.0, 2.0, 3.0, 4.0, 5.0],
        }),
        deployment: DeploymentObservation {
            source_scope: DeploymentSourceScope::BitcoinCoreConfiguredEndpoint,
            status: DeploymentObservationStatus::NotExposed,
            observed_alias: None,
            reported_state: None,
            error_category: None,
        },
        route_confidence: None,
    }
}

fn make_attestation_header(device_id: &str, payload_hash: &str) -> String {
    let secp = Secp256k1::new();
    let secret_key = SecretKey::from_slice(&[1u8; 32]).unwrap();
    let pubkey = secp256k1::PublicKey::from_secret_key(&secp, &secret_key);

    let mut hasher = Sha256::new();
    hasher.update(ATTESTATION_SIGNING_DOMAIN);
    hasher.update(payload_hash.as_bytes());
    hasher.update(device_id.as_bytes());
    let msg = Message::from_digest(hasher.finalize().into());

    let sig = secp.sign_ecdsa(&msg, &secret_key);

    let att = Attestation {
        device_id: device_id.to_string(),
        signature: hex::encode(sig.serialize_compact()),
        payload: payload_hash.to_string(),
        public_key: hex::encode(pubkey.serialize()),
    };

    serde_json::to_string(&AttestationRequest::Ecdsa(att)).unwrap()
}

fn sample_job_card_request() -> JobCardSettlementRequest {
    JobCardSettlementRequest {
        job_card: ConxianJobCard {
            context: "https://conxian.org/ns/job-card/v2".to_string(),
            r#type: "PaymentJob".to_string(),
            work_intent: WorkIntent {
                sender_address: "alice".to_string(),
                receiver_address: "bob".to_string(),
                amount_sbtc: 1000,
                town_name: Some("Cape Town".to_string()),
                country_code: Some("ZA".to_string()),
            },
        },
        bitvm_attestation: BitVmAttestation {
            prover_id: "prover-1".to_string(),
            commitment_hash: "0x123".to_string(),
            state_root: "0xabc".to_string(),
            proof_hash: "0xdef".to_string(),
            verifier_address: "ST123".to_string(),
        },
    }
}

#[tokio::test]
async fn test_health_check() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "status": "ok", "service": "conxian-gateway" })
    );
}

/// Proof Guild challenge Conxian/conxian-gateway#828: the capability manifest
/// must never advertise a non-routable adapter as supported. `bitvm3` is in the
/// runtime adapter map (`cmd/gateway/src/main.rs`) and in this harness, but has
/// no Core taxonomy `Chain` binding, so the live endpoint must report it
/// `unavailable`. Run with `--nocapture` for the response transcript.
#[tokio::test]
async fn test_capability_manifest_never_advertises_unroutable_adapter_as_supported() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/capabilities")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    eprintln!("GET /api/v1/capabilities -> {body}");

    let adapters = body["adapters"].as_array().expect("adapter manifest");
    let adapter = |id: &str| -> serde_json::Value {
        adapters
            .iter()
            .find(|a| a["adapter_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} is advertised"))
    };

    // The unmapped research-lane adapter: no routable class, no Core binding.
    let bitvm3 = adapter("bitvm3");
    assert_eq!(bitvm3["operation_classes"], json!(["unavailable"]));
    assert!(
        bitvm3["chain"].is_null() && bitvm3["family"].is_null(),
        "bitvm3 must not claim a Core taxonomy binding: {bitvm3}"
    );

    // Control: a taxonomy-bound adapter keeps its routable classes, proving the
    // `unavailable` result is a classification and not a blanket failure.
    let liquid = adapter("liquid");
    assert_eq!(
        liquid["operation_classes"],
        json!(["observe", "route", "prepare"])
    );
    assert_eq!(liquid["chain"], json!("liquid"));
    assert!(liquid["family"].is_string());

    // Counterexample guard: no advertised adapter carries a routable operation
    // class without the Core `Chain` binding that justifies it.
    for entry in adapters {
        let id = entry["adapter_id"].as_str().expect("adapter id");
        let classes = entry["operation_classes"].as_array().expect("classes");
        let routable = classes
            .iter()
            .any(|class| matches!(class.as_str(), Some("observe" | "route" | "prepare")));
        if routable {
            assert!(
                entry["chain"].is_string() && entry["family"].is_string(),
                "counterexample: {id} is advertised routable without a Core Chain binding"
            );
        } else {
            assert!(
                entry["chain"].is_null(),
                "counterexample: {id} claims a Core Chain binding without a routable class"
            );
        }
    }
}

#[tokio::test]
async fn test_alex_quote_marks_simulated_source_explicitly() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alex/quote?token_x=sBTC&token_y=STX&amount=1")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["quote"], "100");
    assert_eq!(body["source"], "fixture");
    assert_eq!(body["status"], "FIXTURE");
    assert_eq!(body["endpoint"], "simulated");
}

#[tokio::test]
async fn test_alex_swap_is_stably_execution_disabled() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let payload = json!({
        "token_x": "sBTC",
        "token_y": "STX",
        "factor": 100000000,
        "amount": 100,
        "min_dy": 90
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alex/swap")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["code"], "ALEX_EXECUTION_DISABLED");
}

#[tokio::test]
async fn test_alex_prepare_without_bearer_auth_is_denied() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let payload = json!({
        "token_x": "SP000000000000000000002Q6VF78.usdcx",
        "token_y": "SP000000000000000000002Q6VF78.sbtc",
        "factor": 100000000,
        "amount": 100,
        "min_dy": 90
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alex/prepare")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_alex_prepare_without_manifest_is_service_unavailable() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let payload = json!({
        "token_x": "SP000000000000000000002Q6VF78.usdcx",
        "token_y": "SP000000000000000000002Q6VF78.sbtc",
        "factor": 100000000,
        "amount": 100,
        "min_dy": 90
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/alex/prepare")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["code"], "ALEX_MANIFEST_UNAVAILABLE");
}

#[tokio::test]
async fn test_alex_prepare_legacy_x402_header_does_not_change_denial() {
    async fn request(x402: Option<&str>) -> (StatusCode, serde_json::Value) {
        let state = Arc::new(RwLock::new(GatewayState::default()));
        let app = setup_app(state);
        let payload = json!({
            "token_x": "SP000000000000000000002Q6VF78.usdcx",
            "token_y": "SP000000000000000000002Q6VF78.sbtc",
            "factor": 100000000,
            "amount": 100,
            "min_dy": 90
        });
        let mut request = Request::builder()
            .uri("/api/v1/alex/prepare")
            .method("POST")
            .header("Authorization", format!("Bearer {}", TEST_TOKEN))
            .header("Content-Type", "application/json");
        if let Some(value) = x402 {
            request = request.header("x-402-payment", value);
        }
        let response = app
            .oneshot(
                request
                    .body(Body::from(serde_json::to_string(&payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body_bytes).unwrap())
    }

    let without_header = request(None).await;
    let with_header = request(Some("arbitrary-legacy-proof")).await;
    assert_eq!(without_header, with_header);
    assert_eq!(without_header.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(without_header.1["code"], "ALEX_MANIFEST_UNAVAILABLE");
}

#[tokio::test]
async fn test_alex_prepare_rejects_invalid_amount_and_min_dy_before_manifest_lookup() {
    for (amount, min_dy, expected_code) in [
        (0, Some(90), "ALEX_INVALID_AMOUNT"),
        (100, None, "ALEX_INVALID_MIN_DY"),
        (100, Some(0), "ALEX_INVALID_MIN_DY"),
    ] {
        let state = Arc::new(RwLock::new(GatewayState::default()));
        let app = setup_app(state);
        let payload = json!({
            "token_x": "SP000000000000000000002Q6VF78.usdcx",
            "token_y": "SP000000000000000000002Q6VF78.sbtc",
            "factor": 100000000,
            "amount": amount,
            "min_dy": min_dy
        });
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/alex/prepare")
                    .method("POST")
                    .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                    .header("Content-Type", "application/json")
                    .body(Body::from(serde_json::to_string(&payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body["code"], expected_code);
    }
}

#[tokio::test]
async fn test_get_state_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/state")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_get_metrics_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/metrics")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_verify_attestation_resolves_its_admission() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state.clone());

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .header("Content-Type", "application/json")
                .body(Body::from(make_attestation_header("device-1", "payload-1")))
                .unwrap(),
        )
        .await
        .unwrap();

    // Whether the attestation verifies is not the point: an admission must
    // always leave a resolved outcome behind.
    assert!(response.status().is_success() || response.status().is_client_error());
    let metrics = state.read().unwrap().metrics.clone();
    assert_eq!(metrics.verification_requests, 1);
    assert_eq!(
        metrics.verification_success + metrics.verification_failure,
        1
    );
}

#[tokio::test]
async fn test_verify_attestation_refusal_is_not_an_admission() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state.clone());

    let body = serde_json::json!({
        "BitVm": {
            "prover_id": "prover-1",
            "commitment_hash": "aa",
            "state_root": "bb"
        }
    })
    .to_string();

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .header("Content-Type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();

    assert!(response.status().is_client_error() || response.status().is_server_error());
    assert_eq!(state.read().unwrap().metrics.verification_requests, 0);
}

#[tokio::test]
async fn test_metrics_report_verification_conservation() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut current = state.write().unwrap();
        current.metrics.verification_requests = 12;
        current.metrics.verification_success = 9;
        current.metrics.verification_failure = 2;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/metrics")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let spiral = &body["verification_spiral"];
    assert_eq!(spiral["arrivals"], 12);
    assert_eq!(spiral["completed"], 9);
    assert_eq!(spiral["failed"], 2);
    assert_eq!(spiral["residual"], 1);
    assert_eq!(spiral["equilibrium"], "backlog");
}

#[tokio::test]
async fn test_prometheus_reports_verification_in_flight() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut current = state.write().unwrap();
        current.metrics.verification_requests = 12;
        current.metrics.verification_success = 9;
        current.metrics.verification_failure = 2;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("conxian_verification_in_flight 1"), "{body}");
}

#[tokio::test]
async fn test_get_sovereign_yield_index_reports_unavailable() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut current = state.write().unwrap();
        current.metrics.syi_index = 0.078;
        current.metrics.last_treasury_update = 1_700_000_000;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/treasury/syi")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["status"], "unavailable");
    assert!(body["syi_rate"].is_null());
    assert!(body["timestamp"].is_null());
    assert_eq!(body["reason"], "provider_evidence_unqualified");
}

#[tokio::test]
async fn test_get_state_masks_unqualified_treasury_metrics() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut current = state.write().unwrap();
        current.metrics.treasury_balance_stx = 1_000_000.0;
        current.metrics.treasury_balance_btc = 1_050_000_000;
        current.metrics.sbtc_liquidity = 5_000_000.0;
        current.metrics.syi_index = 0.078;
        current.metrics.last_treasury_update = 1_700_000_000;
        current.metrics.fx_rmb_usd = 0.1425;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/state")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["metrics"]["treasury_data_status"], "unavailable");
    for field in [
        "treasury_balance_stx",
        "treasury_balance_btc",
        "last_treasury_update",
        "sbtc_liquidity",
        "syi_index",
        "fx_rmb_usd",
        "fx_rub_usd",
        "fx_inr_usd",
        "fx_aed_usd",
    ] {
        assert!(
            body["metrics"][field].is_null(),
            "{field} must not be published"
        );
    }
}

#[tokio::test]
async fn test_metrics_json_masks_unqualified_treasury_values() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut current = state.write().unwrap();
        current.metrics.treasury_balance_stx = 1_000_000.0;
        current.metrics.treasury_balance_btc = 1_050_000_000;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/metrics")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["treasury_data_status"], "unavailable");
    assert!(body["treasury_balance_stx"].is_null());
    assert!(body["treasury_balance_btc"].is_null());
    assert!(body["syi_rate"].is_null());
    assert!(body["treasury_timestamp"].is_null());
}

#[tokio::test]
async fn test_core_shadow_observation_requires_authentication() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let observer = Arc::new(StaticShadowObserver {
        result: Ok(sample_shadow_observation()),
    });
    let app = setup_app_with_shadow_observer(state, observer);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/core/shadow-observation")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_core_shadow_observation_disabled_returns_stable_503() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/core/shadow-observation")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({ "error": "bitcoin_core_shadow_observation_disabled" })
    );
}

#[tokio::test]
async fn test_core_shadow_observation_success_is_bounded_and_observation_only() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let observer = Arc::new(StaticShadowObserver {
        result: Ok(sample_shadow_observation()),
    });
    let app = setup_app_with_shadow_observer(state, observer);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/core/shadow-observation")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["schema_version"], 1);
    assert_eq!(body["mode"], "shadow");
    assert_eq!(body["scope"], "bitcoin_core_configured_endpoint");
    assert_eq!(body["decision_use"], "observation_only");
    assert_eq!(
        body["provenance"]["source"],
        "configured_bitcoin_core_endpoint"
    );
    assert_eq!(
        body["provenance"]["scope"],
        "bitcoin_core_configured_endpoint"
    );
    assert_eq!(body["provenance"]["network_scope"], "not_bitcoin_network");
    assert_eq!(body["provenance"]["read_only"], true);
    assert_eq!(body["network_info"]["data"]["version"], 310000);
    assert_eq!(body["fee_estimates"].as_array().unwrap().len(), 3);
    assert_eq!(body["fee_estimates"][0]["target_blocks"], 2);
    assert_eq!(body["fee_estimates"][1]["target_blocks"], 6);
    assert_eq!(body["fee_estimates"][2]["target_blocks"], 12);
    assert_eq!(body["fee_estimates"][0]["unit"], "sat_per_vbyte");
    assert_eq!(body["fee_estimates"][1]["availability"], "no_estimate");
    assert!(body["fee_estimates"][1].get("fee_rate_sat_vb").is_none());
    assert_eq!(
        body["best_block_stats"]["data"]["fee_rate_percentiles_sat_vb"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        body["deployment"]["source_scope"],
        "bitcoin_core_configured_endpoint"
    );

    let serialized = body.to_string();
    for forbidden in [
        "rpc_url",
        "credential",
        "subversion",
        "peer",
        "txid",
        "address",
        "route_id",
        "raw_error",
        "network_consensus",
    ] {
        assert!(!serialized.contains(forbidden), "leaked field: {forbidden}");
    }
}

#[tokio::test]
async fn test_core_shadow_observation_preserves_independent_partial_sources() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let mut observation = sample_shadow_observation();
    observation.blockchain_info = SourceObservation {
        availability: ObservationAvailability::Unavailable,
        data: None,
        error_category: Some(ObservationErrorCategory::Transport),
        observed_at_unix: 0,
    };
    observation.best_block_stats = SourceObservation {
        availability: ObservationAvailability::DependencyUnavailable,
        data: None,
        error_category: None,
        observed_at_unix: 0,
    };
    observation.mempool_info = SourceObservation {
        availability: ObservationAvailability::Unavailable,
        data: None,
        error_category: Some(ObservationErrorCategory::InvalidResponse),
        observed_at_unix: 0,
    };
    let observer = Arc::new(StaticShadowObserver {
        result: Ok(observation),
    });
    let app = setup_app_with_shadow_observer(state, observer);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/core/shadow-observation")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["network_info"]["availability"], "observed");
    assert_eq!(body["blockchain_info"]["availability"], "unavailable");
    assert_eq!(body["blockchain_info"]["error_category"], "transport");
    assert_eq!(
        body["best_block_stats"]["availability"],
        "dependency_unavailable"
    );
    assert_eq!(body["mempool_info"]["availability"], "unavailable");
    assert_eq!(body["deployment"]["status"], "not_exposed");
}

#[tokio::test]
async fn test_core_shadow_observation_catastrophic_failure_is_stable_503() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let observer = Arc::new(StaticShadowObserver {
        result: Err(ShadowObserverFailure {
            category: ObservationErrorCategory::Internal,
        }),
    });
    let app = setup_app_with_shadow_observer(state, observer);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/core/shadow-observation")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({ "error": "bitcoin_core_shadow_observation_unavailable" })
    );
}

#[tokio::test]
async fn test_core_shadow_observation_is_not_exposed_in_prometheus() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let observer = Arc::new(StaticShadowObserver {
        result: Ok(sample_shadow_observation()),
    });
    let app = setup_app_with_shadow_observer(state, observer);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(!body.contains("shadow_observation"));
    assert!(!body.contains("bitcoin_core_configured_endpoint"));
}

#[tokio::test]
async fn test_mempool_telemetry_requires_authentication() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/mempool/telemetry")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_mempool_telemetry_authorized_and_scoped() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let persistence = Arc::new(StaticPersistence {
        state: PersistentState {
            bitcoin_height: 0,
            stacks_height: 0,
            mempool_pending_txs: vec![TrackedMempoolTx {
                txid: "tracked-txid-must-not-appear".to_string(),
                first_seen_at: 10,
                last_evaluated_at: Some(100),
                last_bump_at: Some(120),
                bump_attempts: 2,
                current_fee_rate_sat_vb: 10,
                target_fee_rate_sat_vb: Some(14),
                replaceable: true,
                cpfp_eligible: true,
                status: MempoolTxStatus::BumpBroadcasted,
                last_bump_strategy: Some(FeeBumpStrategy::Rbf),
                last_error: Some("must-not-appear".to_string()),
                replacement_txid: Some("replacement-must-not-appear".to_string()),
                lease_owner: None,
                lease_id: None,
                lease_expires_at: None,
                record_generation: 0,
            }],
        },
    });
    let app = setup_app_with_persistence(state, persistence);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/mempool/telemetry")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

    assert_eq!(body["schema_version"], 2);
    assert_eq!(body["scope"], "gateway_tracked_transactions");
    assert_eq!(body["network_mempool_observation"], "not_configured");
    assert_eq!(body["availability"], "available");
    assert_eq!(body["tracked_transaction_count"], 1);
    assert_eq!(body["status_counts"]["bump_broadcasted"], 1);
    assert_eq!(body["replaceable_tracked_total"], 1);
    assert_eq!(body["cpfp_capable_tracked_total"], 1);
    assert_eq!(body["bump_attempts_current_total"], 2);
    assert_eq!(body["last_bump_strategy_counts"]["rbf"], 1);
    assert_eq!(body["last_updated_at"], 120);
    assert!(!body.to_string().contains("tracked-txid-must-not-appear"));
    assert!(!body.to_string().contains("must-not-appear"));
}

#[tokio::test]
async fn test_mempool_telemetry_missing_persistence_returns_stable_503() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/mempool/telemetry")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["error"], "tracked_mempool_state_not_configured");
}

#[tokio::test]
async fn test_mempool_telemetry_failing_persistence_returns_stable_503() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app_with_persistence(state, Arc::new(FailingPersistence));

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/bitcoin/mempool/telemetry")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["error"], "tracked_mempool_state_unavailable");
    assert!(!body.contains("backend-error-must-not-appear"));
}

#[tokio::test]
async fn test_prometheus_metrics_persisted_telemetry_is_bounded_and_scoped() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let persistence = Arc::new(StaticPersistence {
        state: PersistentState {
            bitcoin_height: 0,
            stacks_height: 0,
            mempool_pending_txs: vec![
                TrackedMempoolTx {
                    txid: "metrics-txid-must-not-appear".to_string(),
                    status: MempoolTxStatus::Pending,
                    last_bump_strategy: Some(FeeBumpStrategy::Rbf),
                    last_error: Some("metrics-error-must-not-appear".to_string()),
                    replacement_txid: Some("replacement-must-not-appear".to_string()),
                    ..TrackedMempoolTx::default()
                },
                TrackedMempoolTx {
                    txid: "metrics-txid-two-must-not-appear".to_string(),
                    status: MempoolTxStatus::Stuck,
                    last_bump_strategy: Some(FeeBumpStrategy::Cpfp),
                    ..TrackedMempoolTx::default()
                },
            ],
        },
    });
    let app = setup_app_with_persistence(state, persistence);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; version=0.0.4")
    );
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();

    assert!(body.contains("conxian_gateway_tracked_mempool_state_available 1"));
    assert!(body.contains("conxian_gateway_tracked_mempool_transactions 2"));
    assert!(
        body.contains("conxian_gateway_tracked_mempool_transactions_status{status=\"PENDING\"} 1")
    );
    assert!(
        body.contains("conxian_gateway_tracked_mempool_transactions_status{status=\"STUCK\"} 1")
    );
    assert!(body.contains(
        "conxian_gateway_tracked_mempool_last_bump_strategy_records{strategy=\"RBF\"} 1"
    ));
    assert!(body.contains(
        "conxian_gateway_tracked_mempool_last_bump_strategy_records{strategy=\"CPFP\"} 1"
    ));
    assert!(!body.contains("metrics-txid-must-not-appear"));
    assert!(!body.contains("metrics-txid-two-must-not-appear"));
    assert!(!body.contains("metrics-error-must-not-appear"));
    assert!(!body.contains("replacement-must-not-appear"));
}

#[tokio::test]
async fn test_prometheus_metrics_unavailable_omits_aggregate_samples() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app_with_persistence(state, Arc::new(FailingPersistence));

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();

    assert!(body.contains("conxian_gateway_tracked_mempool_state_available 0"));
    assert!(!body
        .lines()
        .any(|line| line.starts_with("conxian_gateway_tracked_mempool_transactions ")));
    assert!(!body
        .lines()
        .any(|line| { line.starts_with("conxian_gateway_tracked_mempool_transactions_status{") }));
    assert!(!body.lines().any(|line| {
        line.starts_with("conxian_gateway_tracked_mempool_last_bump_strategy_records{")
    }));
    assert!(!body.contains("backend-error-must-not-appear"));
}

#[tokio::test]
async fn test_fiat_session_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "amount": 100.0,
        "currency": "USD",
        "wallet_address": "SP123"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/session")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("x-conxian-tenant", "tenant_test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_fiat_session_rejects_unknown_tenant() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "amount": 100.0,
        "currency": "USD",
        "wallet_address": "SP123"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/session")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("x-conxian-tenant", "third_party")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_fiat_session_rejects_missing_tenant() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "amount": 100.0,
        "currency": "USD",
        "wallet_address": "SP123"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/session")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_fiat_webhook_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "status": "completed",
        "tx_id": "tx-123"
    });

    let raw_payload = serde_json::to_string(&payload).unwrap();
    let mut mac = HmacSha256::new_from_slice(TEST_FIAT_SECRET.as_bytes()).unwrap();
    mac.update(raw_payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let webhook_payload = json!({
        "provider": "ramp",
        "event_type": "ORDER_CREATED",
        "reference_id": "ref123",
        "amount": 100.0,
        "status": "SUCCESS",
        "signature": signature,
        "raw_payload": raw_payload
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_fiat_webhook_duplicate_returns_conflict() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "status": "completed",
        "tx_id": "tx-123"
    });

    let raw_payload = serde_json::to_string(&payload).unwrap();
    let mut mac = HmacSha256::new_from_slice(TEST_FIAT_SECRET.as_bytes()).unwrap();
    mac.update(raw_payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let webhook_payload = json!({
        "provider": "ramp",
        "event_type": "ORDER_CREATED",
        "reference_id": "ref123",
        "amount": 100.0,
        "status": "SUCCESS",
        "signature": signature,
        "raw_payload": raw_payload
    });

    // First call
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    // Duplicate call
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_send_otp_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "phone_number": "+27123456789",
        "channel": "sms"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/a2p/otp")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

/// Obtain a server-issued x402 challenge for `path`: one probe returns a 402
/// carrying the challenge id the client must pay and return.
async fn x402_obtain_challenge(app: &axum::Router, path: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    body["challenge"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn test_sync_erp_ledger_odata() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let challenge = x402_obtain_challenge(&app, "/api/v1/erp/sync").await;

    let payload = json!({
        "value": [
            { "DocNum": "1001", "DocTotal": 50.0, "DocCur": "USD" }
        ]
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/erp/sync")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", challenge)
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_settle_job_card_produces_proposal() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let challenge = x402_obtain_challenge(&app, "/api/v1/settle").await;

    let payload = sample_job_card_request();

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", challenge)
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["status"], "proposed");
    assert!(body["proposal_id"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(body["state"], "PROPOSED");
    assert!(body["created_at"].is_u64());
    assert!(body.get("txid").is_none());
}

#[tokio::test]
async fn test_ingress_iso20022_authorized() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let xml_payload = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.07">
    <FIToFICstmrCdtTrf>
        <GrpHdr><MsgId>MSG-001</MsgId><IntrBkSttlmDt>2026-10-13</IntrBkSttlmDt></GrpHdr>
        <CdtTrfTxInf>
            <PmtId><InstrId>INSTR-001</InstrId><EndToEndId>E2E-001</EndToEndId></PmtId>
            <IntrBkSttlmAmt Ccy="ZAR">125.50</IntrBkSttlmAmt>
            <Dbtr><Nm>Originating Bank</Nm></Dbtr>
            <Cdtr><Nm>Receiving Bank</Nm></Cdtr>
        </CdtTrfTxInf>
    </FIToFICstmrCdtTrf>
</Document>"#;

    let payload_hash = sha256_hex(xml_payload.as_bytes());
    let device_id = format!("{}test-device", TEE_DEVICE_ID_PREFIX);
    let attestation_header = make_attestation_header(&device_id, &payload_hash);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let trust_metadata = json!({
        "system": "IBC",
        "trust_tier": "T2",
        "policy": {
            "policy_id": "P-123",
            "policy_version": "1.0",
            "allowed_systems": []
        },
        "evidence": {
            "source": "TEE",
            "reference": "REF-456"
        },
        "freshness": {
            "observed_at_epoch_secs": now,
            "max_age_secs": 3600
        }
    });

    let challenge = x402_obtain_challenge(&app, "/api/v1/ingress/iso20022").await;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/iso20022")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", challenge)
                .header("x-conxian-attestation", attestation_header)
                .header(
                    "x-conxian-trust-metadata",
                    serde_json::to_string(&trust_metadata).unwrap(),
                )
                .header("Content-Type", "application/xml")
                .body(Body::from(xml_payload))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let proposal: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(proposal["envelope"]["payload"]["transaction_id"], "MSG-001");
    assert_eq!(proposal["envelope"]["payload"]["amount_minor"], 12_550);
    assert_eq!(proposal["envelope"]["payload"]["currency"], "ZAR");
    assert_eq!(proposal["envelope"]["payload"]["finality"], "UNKNOWN");
}

#[tokio::test]
async fn test_ingress_fdc3_payment_translates_to_pacs008() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payment = json!({
        "type": "fdc3.payment",
        "id": { "UETR": "123e4567-e89b-12d3-a456-426614174000" },
        "name": "ISO 20022 pacs.008 Settlement",
        "amount": 125.55,
        "currency": "ZAR",
        "debtor": {
            "name": "Originating Bank",
            "account": "ZA12345678901234567890"
        },
        "creditor": {
            "name": "Receiving Bank",
            "account": "ZA09876543210987654321"
        },
        "networkRouting": { "settlementDate": "2026-10-13" }
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/fdc3/payment")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(payment.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["type"], "fdc3.transactionResult");
    assert_eq!(result["status"], "Created");
    assert_eq!(
        result["context"]["payload"]["transaction_id"],
        "123e4567-e89b-12d3-a456-426614174000"
    );
    assert_eq!(result["context"]["payload"]["amount_minor"], 12_555);
    assert_eq!(result["context"]["payload"]["currency"], "ZAR");
    assert_eq!(result["context"]["payload"]["finality"], "UNKNOWN");
    assert!(result["message"]
        .as_str()
        .unwrap()
        .contains("no settlement was executed"));
}

#[tokio::test]
async fn test_ingress_fdc3_payment_fails_closed_without_creditor_account() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payment = json!({
        "type": "fdc3.payment",
        "id": { "UETR": "123e4567-e89b-12d3-a456-426614174001" },
        "amount": 10.0,
        "currency": "ZAR",
        "debtor": { "account": "ZA12345678901234567890" },
        "creditor": { "name": "No Account" }
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/fdc3/payment")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(payment.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["type"], "fdc3.transactionResult");
    assert_eq!(result["status"], "Failed");
    assert!(result["message"].as_str().unwrap().contains("account"));
}

#[tokio::test]
async fn test_ingress_fdc3_payment_requires_explicit_context_type() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payment = json!({
        "id": { "UETR": "123e4567-e89b-12d3-a456-426614174002" },
        "amount": 10.0,
        "currency": "ZAR",
        "debtor": { "account": "ZA12345678901234567890" },
        "creditor": { "account": "ZA09876543210987654321" }
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/fdc3/payment")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(payment.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["status"], "Failed");
    assert!(result["message"]
        .as_str()
        .unwrap()
        .contains("type must be fdc3.payment"));
}

#[tokio::test]
async fn test_ingress_fdc3_payment_requires_auth() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fdc3/payment")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_ingress_iso20022_missing_trust_metadata_blocked() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let challenge = x402_obtain_challenge(&app, "/api/v1/ingress/iso20022").await;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/iso20022")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", challenge)
                .body(Body::from("<xml></xml>"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_ingress_iso20022_denied_combo_blocked() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let trust_metadata = json!({
        "system": "HYPERLANE",
        "trust_tier": "T4",
        "policy": {
            "policy_id": "P-123",
            "policy_version": "1.0",
            "allowed_systems": []
        },
        "evidence": {
            "source": "TEE",
            "reference": "REF-456"
        },
        "freshness": {
            "observed_at_epoch_secs": now,
            "max_age_secs": 3600
        }
    });

    let challenge = x402_obtain_challenge(&app, "/api/v1/ingress/iso20022").await;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/ingress/iso20022")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", challenge)
                .header(
                    "x-conxian-trust-metadata",
                    serde_json::to_string(&trust_metadata).unwrap(),
                )
                .body(Body::from("<xml></xml>"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

#[tokio::test]
async fn test_x402_middleware_rejection_issues_server_invoice() {
    // No challenge supplied: a protected route returns a server-issued 402 that
    // carries the invoice the client must pay (never a random UUID alone).
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["code"], "l402_required");
    assert_eq!(body["amount_satoshi"], 1000);
    assert!(body["challenge"].as_str().is_some_and(|c| !c.is_empty()));
    assert!(body["invoice"].as_str().is_some_and(|i| !i.is_empty()));
}

#[tokio::test]
async fn test_x402_middleware_rejects_client_supplied_invoice() {
    // A challenge the server never issued is rejected with 402 (not paid).
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("payment-required", "lnbc1client-supplied-invoice")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["code"], "l402_unknown_challenge");
}

/// A backend that issues a fixed invoice and reports a fixed settlement state,
/// so the server-issued flow can be exercised through the HTTP layer.
struct ServerIssuedTestBackend {
    settled: bool,
    amount_sats: Option<u64>,
}

#[async_trait]
impl LightningBackend for ServerIssuedTestBackend {
    async fn settle_payment(
        &self,
        _request: LightningSettlementRequest,
    ) -> Result<LightningSettlementResponse, LightningBackendError> {
        Err(LightningBackendError::Unavailable)
    }

    async fn create_invoice(
        &self,
        _amount_sats: u64,
        _expiry_seconds: u64,
        _description: &str,
    ) -> Result<IssuedInvoice, LightningBackendError> {
        Ok(IssuedInvoice {
            bolt11: "lnbc1servertestinvoice".to_string(),
            payment_hash: "server-test-payment-hash".to_string(),
        })
    }

    async fn lookup_invoice(
        &self,
        _payment_hash: &str,
    ) -> Result<InvoiceSettlement, LightningBackendError> {
        Ok(InvoiceSettlement {
            settled: self.settled,
            amount_sats: self.amount_sats,
        })
    }
}

async fn issue_and_pay(settled: bool, amount_sats: Option<u64>) -> (StatusCode, serde_json::Value) {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let adapter = Arc::new(LightningAdapter::new(Arc::new(ServerIssuedTestBackend {
        settled,
        amount_sats,
    })));
    let app = setup_app_with_lightning(state, adapter);

    // 1. Obtain the server-issued challenge.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let challenge: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let challenge_id = challenge["challenge"].as_str().unwrap().to_string();

    // 2. Return the challenge after "paying"; the middleware verifies settlement.
    let payload = sample_job_card_request();
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("payment-required", challenge_id)
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn test_x402_settled_server_issued_challenge_is_served() {
    // A settled server-issued challenge passes the payment gate and the handler
    // produces a settlement proposal (200), which proves the request reached it
    // rather than being blocked at the gate.
    let (status, body) = issue_and_pay(true, Some(1000)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "proposed");
}

#[tokio::test]
async fn test_x402_unsettled_invoice_is_not_served() {
    let (status, body) = issue_and_pay(false, Some(0)).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["code"], "l402_invoice_not_settled");
}

#[tokio::test]
async fn test_x402_underpaid_invoice_is_not_served() {
    let (status, body) = issue_and_pay(true, Some(500)).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["code"], "lightning_amount_mismatch");
}

#[tokio::test]
async fn test_x402_backend_without_invoice_support_is_unavailable() {
    // The fail-closed production backend cannot issue invoices, so a protected
    // route returns 503 rather than serving for free.
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app_with_lightning(
        state,
        Arc::new(LightningAdapter::new(Arc::new(
            conxian_api::lightning::ProductionLightningBackend,
        ))),
    );
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settle")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}
#[tokio::test]
async fn test_handoff_sequence() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    // 1. Get initial status
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/handoff/status")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["current_state"], "BootstrapActive");

    // 2. Update to AuditInProgress
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/handoff/update")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from("\"SabAuditInProgress\""))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    // 3. Verify destination change
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/handoff/status")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["current_state"], "SabAuditInProgress");
    // Should now point to treasury instead of bootstrap
    assert_ne!(body["treasury_destination"], body["bootstrap_wallet"]);
}

#[tokio::test]
async fn test_admin_release_approval_request() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "release_id": "v1.9.2",
        "artifact_hash": "sha256:abc...",
        "environment": "production",
        "requester": "jules"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/request-approval")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body["action_id"].as_str().unwrap().starts_with("req-"));
    assert_eq!(body["status"], "pending");
}

#[tokio::test]
async fn test_admin_release_decision_submission() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "release_id": "v1.9.2",
        "decision": "approved",
        "approver": "sab-admin",
        "reason": "Verified security gates"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/decision")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body["action_id"].as_str().unwrap().starts_with("dec-"));
    assert_eq!(body["status"], "approved");
}

#[tokio::test]
async fn test_admin_governance_decision_submission() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "proposal_id": "gov-123",
        "decision": "approved",
        "voter": "dao-member-1",
        "signature": "0x..."
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/governance/decision")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body["action_id"].as_str().unwrap().starts_with("gov-"));
    assert_eq!(body["status"], "approved");
}

#[tokio::test]
async fn test_list_supported_chains() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/list")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body["supported_chains"].is_array());
    let chains: Vec<&str> = body["supported_chains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert!(chains.contains(&"bitvm"));
    assert!(chains.contains(&"bitvm3"));
    // Gateway #526: the legacy surface is explicitly deprecated and carries no
    // availability claim; consumers must use the capability manifest.
    assert_eq!(body["deprecated"], true);
    assert_eq!(body["availability_claim"], false);
    assert_eq!(body["capability_manifest"], "/api/v1/capabilities");
}

#[tokio::test]
async fn test_get_liquid_chain_height() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/liquid/height")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // Since the RPC is fake/localhost, it might fail, but let's check it's routed
    assert!(
        response.status() == StatusCode::OK
            || response.status() == StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn test_verify_state_proof_babylon() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "type": "finality_gadget",
        "evidence": "0x..."
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/babylon/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "babylon");
    assert_eq!(body["verified"], true);
}

#[tokio::test]
async fn test_verify_state_proof_bitvm_returns_typed_unavailable() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "root_hash": "0xabc..."
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/bitvm/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "bitvm");
    assert_eq!(body["status"], "unsupported");
    assert_eq!(body["code"], "verifier_unavailable");
    assert_eq!(body["authoritative"], false);
    assert!(body.get("verified").is_none());
}

#[tokio::test]
async fn test_verify_state_proof_bitvm3_returns_typed_unavailable() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "root_hash": "0xdeadbeef..."
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/bitvm3/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "bitvm3");
    assert_eq!(body["status"], "unsupported");
    assert_eq!(body["code"], "verifier_unavailable");
    assert_eq!(body["authoritative"], false);
    assert_eq!(body["message"], "BitVM3 verification is unavailable");
    assert!(body.get("verified").is_none());
}

#[tokio::test]
async fn test_prepare_chain_tx_bitvm3_returns_research_only() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({ "dummy": true });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/bitvm3/prepare")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "bitvm3");
    assert_eq!(body["status"], "research_only");
    assert_eq!(body["experimental"], true);
    assert_eq!(body["production_supported"], false);
    assert_eq!(body["cryptographic_verification"], false);
    assert!(body["issue"].as_str().unwrap().contains("189"));
}

#[tokio::test]
async fn test_get_bitvm3_chain_height_returns_zero() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/bitvm3/height")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "bitvm3");
    assert_eq!(body["height"], 0);
}

#[tokio::test]
async fn test_verify_state_proof_bitvm_rejects_legacy_payload_shapes() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payloads = [
        json!({"root_hash": "0xabc123"}),
        json!({
            "proof": {"a": "looks-like-a-proof", "b": "arbitrary"},
            "verified": true
        }),
        json!({}),
    ];

    for payload in payloads {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/chains/bitvm/verify")
                    .method("POST")
                    .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                    .header("Content-Type", "application/json")
                    .header("x-402-payment", "proof-test")
                    .body(Body::from(serde_json::to_string(&payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body["chain"], "bitvm");
        assert_eq!(body["status"], "unsupported");
        assert_eq!(body["code"], "verifier_unavailable");
        assert_eq!(body["authoritative"], false);
        assert!(!body["verified"].as_bool().unwrap_or(false));
    }

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/bitvm/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from("{malformed-json"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body_bytes);
    assert!(!body.contains("verified"));
}

#[tokio::test]
async fn test_verify_state_proof_liquid_rejects_arbitrary_metadata() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let payload = json!({
        "verified": true,
        "claim": "accepted",
        "proof": "caller-supplied"
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/liquid/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "liquid");
    assert_eq!(body["verified"], false);
}

#[tokio::test]
async fn test_verify_state_proof_liquid_rejects_empty_metadata() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/liquid/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", TEST_X402_PROOF)
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "liquid");
    assert_eq!(body["verified"], false);
}

#[tokio::test]
async fn test_resolve_identity_with_invalid_bip322_signature() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "identifier": "bc1q9v6v5p29n8lyat3tcmz2x7a9k9p0p2v6v5p29n",
        "provider": "web3bio",
        "signature": "dGVzdA=="
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/identity/resolve")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_map_dlc_bond_to_usi_in_compliance() {
    let verifier = ZkcVerifier::new();
    let bond = conxian_core::DlcBond {
        bond_id: "dlc-123".to_string(),
        amount_btc: 1,
        interest_rate: 5.0,
        maturity_date: 1234567890,
        sovereign_alignment: true,
    };

    let usi = verifier.map_dlc_bond_to_usi(&bond);
    assert_eq!(usi.source, conxian_core::SettlementSource::DlcBond);
    assert_eq!(usi.transaction_id, "dlc-123");
    assert_eq!(usi.amount_minor, 100_000_000);
}

#[tokio::test]
async fn test_musig2_aggregation_in_compliance() {
    use conxian_core::musig2::MuSig2Orchestrator;
    let verifier = ZkcVerifier::new();
    // Real compressed secp256k1 public keys (generator multiples).
    let pubkeys = vec![
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798".to_string(),
        "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5".to_string(),
    ];

    let agg_key = verifier.aggregate_pubkeys(&pubkeys).unwrap();
    assert_eq!(agg_key.participant_pubkeys.len(), 2);
    // Real aggregation yields a compressed point, not a "agg-" placeholder.
    assert_eq!(agg_key.aggregated_pubkey.len(), 66);
    assert!(!agg_key.aggregated_pubkey.starts_with("agg-"));
    assert!(hex::decode(&agg_key.aggregated_pubkey).is_ok());

    // Malformed input is rejected rather than silently accepted.
    assert!(verifier
        .aggregate_pubkeys(&["not-a-pubkey".to_string()])
        .is_err());
}

#[tokio::test]
async fn test_verify_attestation_bitvm_rejection() {
    let state = Arc::new(std::sync::RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "type": "BitVm",
        "data": {"prover_id": "p1", "commitment_hash": "c1", "state_root": "r1", "proof_hash": "", "witness_hash": ""}
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["status"], "action_required");
    assert_eq!(body["error"], "action_required");
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("JobCard context"));
}

// ============================================================
// G-24: Fiat Webhook HMAC Verification Tests
// ============================================================

#[tokio::test]
async fn test_fiat_webhook_rejects_invalid_hmac_signature() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "stitch",
        "status": "completed",
        "tx_id": "tx-invalid-sig"
    });

    let raw_payload = serde_json::to_string(&payload).unwrap();
    // Use wrong secret to create invalid HMAC
    let wrong_secret = b"wrong-secret-key-for-testing";
    let mut mac = HmacSha256::new_from_slice(wrong_secret).unwrap();
    mac.update(raw_payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let webhook_payload = json!({
        "provider": "stitch",
        "event_type": "ORDER_CREATED",
        "reference_id": "ref-bad-sig",
        "amount": 100.0,
        "status": "SUCCESS",
        "signature": signature,
        "raw_payload": raw_payload
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["error"], "invalid_signature");
}

#[tokio::test]
async fn test_fiat_webhook_rejects_missing_signature() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({
        "provider": "ramp",
        "status": "completed",
        "tx_id": "tx-no-sig"
    });

    let raw_payload = serde_json::to_string(&payload).unwrap();
    let webhook_payload = json!({
        "provider": "ramp",
        "event_type": "ORDER_CREATED",
        "reference_id": "ref-no-sig",
        "amount": 50.0,
        "status": "SUCCESS",
        "signature": "",
        "raw_payload": raw_payload
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_fiat_webhook_rejects_tampered_payload() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    // Sign a legitimate payload
    let original_payload = json!({
        "provider": "ramp",
        "status": "completed",
        "tx_id": "tx-original"
    });
    let raw_original = serde_json::to_string(&original_payload).unwrap();
    let mut mac = HmacSha256::new_from_slice(TEST_FIAT_SECRET.as_bytes()).unwrap();
    mac.update(raw_original.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    // Tamper: send a different raw_payload but keep the original signature
    let tampered_payload = json!({
        "provider": "ramp",
        "status": "completed",
        "tx_id": "tx-tampered"
    });
    let raw_tampered = serde_json::to_string(&tampered_payload).unwrap();

    let webhook_payload = json!({
        "provider": "ramp",
        "event_type": "ORDER_CREATED",
        "reference_id": "ref-tampered",
        "amount": 100.0,
        "status": "SUCCESS",
        "signature": signature,
        "raw_payload": raw_tampered
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/fiat/webhook")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&webhook_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    // Should reject because signature doesn't match the tampered payload
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

// ============================================================
// G-25: DLC Bond Creation Test
// ============================================================

#[tokio::test]
async fn test_create_dlc_bond_fails_closed_without_orchestrator() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let bond_payload = json!({
        "bond_id": "dlc-test-001",
        "amount_btc": 500000,
        "interest_rate": 0.05,
        "maturity_date": 1750000000u64,
        "sovereign_alignment": true
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/dlc/bond")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&bond_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(
        body["error"],
        "DLC bond orchestration is not configured; no bond was created"
    );
}

#[tokio::test]
async fn test_create_dlc_bond_rejects_missing_bond_id() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let bond_payload = json!({
        "bond_id": "",
        "amount_btc": 500000,
        "interest_rate": 0.05,
        "maturity_date": 1750000000u64,
        "sovereign_alignment": true
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/dlc/bond")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&bond_payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_create_dlc_cet_returns_locked_then_broadcast_ready_adaptor_cet() {
    use secp256k1::Secp256k1;

    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);
    let secp = Secp256k1::new();

    // Oracle announcement + signer keys.
    let oracle_sk = SecretKey::from_slice(&[0x11; 32]).unwrap();
    let oracle_pk = PublicKey::from_secret_key(&secp, &oracle_sk);
    let oracle_nonce_sk = SecretKey::from_slice(&[0x22; 32]).unwrap();
    let oracle_nonce_pk = PublicKey::from_secret_key(&secp, &oracle_nonce_sk);

    let signer_secret = [0x33u8; 32];
    let signer_nonce = [0x44u8; 32];

    let spec = json!({
        "party_a_pubkey": "pk_a",
        "party_b_pubkey": "pk_b",
        "party_a_payout_address": "bc1qparty_a",
        "party_b_payout_address": "bc1qparty_b",
        "total_collateral_sats": 100000000u64,
        "oracle_pubkey": hex::encode(oracle_pk.serialize()),
        "event_id": "btc-usd-2026q3",
        "refund_locktime": 1751328000u64,
        "feerate_sats_per_vbyte": 10u64,
        "funding_inputs": [
            {"txid": "00".repeat(32), "vout": 0, "amount_sats": 50000000u64, "party": "party_a"},
            {"txid": "11".repeat(32), "vout": 1, "amount_sats": 50000000u64, "party": "party_b"}
        ],
        "outcomes": [
            {"outcome": "up", "party_a_payout_sats": 80000000u64, "party_b_payout_sats": 20000000u64}
        ]
    });

    let base = json!({
        "contract_id": "dlc-cet-001",
        "outcome": "up",
        "oracle_nonce": hex::encode(oracle_nonce_pk.serialize()),
        "signer_secret": hex::encode(signer_secret),
        "signer_nonce": hex::encode(signer_nonce),
        "spec": spec.clone()
    });

    // 1) Without the oracle scalar: locked, not broadcast-ready.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/dlc/cet")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&base).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let locked: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(locked["broadcast_ready"], json!(false));
    assert_eq!(locked["completed_signature"], json!(null));
    assert_eq!(locked["adaptor_scalar"].as_str().unwrap().len(), 64);

    // 2) Oracle reveals s = k_o + e_o * d_o for the CET sighash.
    let sighash = hex::decode(locked["cet_sighash"].as_str().unwrap()).unwrap();
    let e_o = {
        let mut h = Sha256::new();
        h.update(b"DLC-ADAPTOR-V1/challenge");
        h.update(oracle_nonce_pk.serialize());
        h.update(oracle_pk.serialize());
        h.update(&sighash);
        let d: [u8; 32] = h.finalize().into();
        secp256k1::Scalar::from_be_bytes(d).unwrap()
    };
    let d_o_e = oracle_sk.mul_tweak(&e_o).unwrap();
    let e_o_scalar = secp256k1::Scalar::from_be_bytes(d_o_e.secret_bytes()).unwrap();
    let s_oracle = oracle_nonce_sk.add_tweak(&e_o_scalar).unwrap();

    let mut with_scalar = base.clone();
    with_scalar["oracle_attestation_scalar"] = json!(hex::encode(s_oracle.secret_bytes()));

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/dlc/cet")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&with_scalar).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let ready: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(ready["broadcast_ready"], json!(true));
    assert_eq!(ready["completed_signature"].as_str().unwrap().len(), 64);

    // 3) Malformed oracle nonce fails closed.
    let mut bad = base.clone();
    bad["oracle_nonce"] = json!("zzzz");
    let response = setup_app(Arc::new(RwLock::new(GatewayState::default())))
        .oneshot(
            Request::builder()
                .uri("/api/v1/dlc/cet")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&bad).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// ============================================================
// G-26: MuSig2 Key Aggregation Test
// ============================================================

#[tokio::test]
async fn test_musig2_aggregate_keys() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let pubkeys = json!({
        "pubkeys": [
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        ]
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/musig2/aggregate-keys")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&pubkeys).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let aggregated = body["aggregated_pubkey"].as_str().unwrap();
    // Real BIP-327 aggregation returns a compressed point, not a placeholder.
    assert_eq!(aggregated.len(), 66);
    assert!(hex::decode(aggregated).is_ok());
}

#[tokio::test]
async fn test_musig2_aggregate_keys_rejects_invalid_points() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let pubkeys = json!({
        "pubkeys": ["not-a-valid-secp256k1-pubkey"]
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/musig2/aggregate-keys")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&pubkeys).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// ============================================================
// G-18: Prometheus Metrics Endpoint Test
// ============================================================

#[tokio::test]
async fn test_prometheus_metrics_endpoint() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    // Pre-seed some metrics to verify they appear
    {
        let mut s = state.write().unwrap();
        s.metrics.total_requests = 42;
        s.metrics.health_requests = 10;
        s.metrics.verification_success = 5;
        s.metrics.treasury_balance_btc = 1_050_000_000;
        s.metrics.syi_index = 0.078;
        s.bitcoin.height = 850_000;
        s.stacks.height = 175_000;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();

    // Verify Prometheus text format
    assert!(body.contains("# HELP conxian_requests_total"));
    assert!(body.contains("# TYPE conxian_requests_total counter"));
    assert!(body.contains("conxian_requests_total 42"));
    assert!(body.contains("conxian_health_requests_total 10"));
    assert!(body.contains("conxian_verification_success_total 5"));
    assert!(body.contains("conxian_treasury_data_available 0"));
    assert!(!body.contains("conxian_treasury_balance_btc"));
    assert!(!body.contains("conxian_syi_index"));
    assert!(body.contains("conxian_bitcoin_height 850000"));
    assert!(body.contains("conxian_stacks_height 175000"));
}

// ============================================================
// G-B2: Multi-currency FX Metrics Test
// ============================================================

#[tokio::test]
async fn test_prometheus_metrics_omits_unqualified_fx_rates() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    {
        let mut s = state.write().unwrap();
        s.metrics.fx_rmb_usd = 0.14;
        s.metrics.fx_rub_usd = 0.011;
        s.metrics.fx_inr_usd = 0.012;
        s.metrics.fx_aed_usd = 0.272;
    }
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();

    assert!(body.contains("conxian_treasury_data_available 0"));
    assert!(!body.contains("conxian_fx_rmb_usd"));
    assert!(!body.contains("conxian_fx_rub_usd"));
    assert!(!body.contains("conxian_fx_inr_usd"));
    assert!(!body.contains("conxian_fx_aed_usd"));
}

// ============================================================
// G-B5: PAPSS Ingress Test
// ============================================================

#[tokio::test]
async fn test_ingress_papss_success() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    // PAPSS settlement attestation: 2-of-2 Afreximbank/central-bank signatures.
    let attestation_secp = Secp256k1::new();
    let papss_keypair1 = Keypair::from_secret_key(
        &attestation_secp,
        &SecretKey::from_slice(&[0x11; 32]).unwrap(),
    );
    let papss_keypair2 = Keypair::from_secret_key(
        &attestation_secp,
        &SecretKey::from_slice(&[0x22; 32]).unwrap(),
    );
    let papss_timestamp = 1750000000u64;
    let papss_hash = PapssAdapter::compute_payload_hash(
        "PAPSS-AFRICA-001",
        "NGBK001",
        "GHBK002",
        250000,
        "NGN",
        papss_timestamp,
    );
    let papss_message = Message::from_digest(Sha256::digest(papss_hash.as_bytes()).into());
    let (papss_pubkey1, _) = papss_keypair1.x_only_public_key();
    let (papss_pubkey2, _) = papss_keypair2.x_only_public_key();
    let papss_sig1 = hex::encode(
        attestation_secp
            .sign_schnorr(&papss_message, &papss_keypair1)
            .as_ref(),
    );
    let papss_sig2 = hex::encode(
        attestation_secp
            .sign_schnorr(&papss_message, &papss_keypair2)
            .as_ref(),
    );

    let papss_payload = json!({
        "PAPSS_MsgId": "PAPSS-AFRICA-001",
        "PAPSS_Amount": 250000,
        "PAPSS_Sender": "NGBK001",
        "PAPSS_Receiver": "GHBK002",
        "PAPSS_Currency": "NGN",
        "PAPSS_TxRef": "REF-PAPSS-001",
        "proof_hash": papss_hash,
        "timestamp": papss_timestamp,
        "settlement_attestations": [
            [hex::encode(papss_pubkey1.serialize()), papss_sig1],
            [hex::encode(papss_pubkey2.serialize()), papss_sig2]
        ],
        "quorum_threshold": 2
    });

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let trust_metadata = json!({
        "system": "IBC",
        "trust_tier": "T1",
        "policy": {
            "policy_id": "CON-791",
            "policy_version": "2026-06-01",
            "allowed_systems": []
        },
        "evidence": {
            "source": "unit-test"
        },
        "freshness": {
            "observed_at_epoch_secs": now,
            "max_age_secs": 3600
        }
    });

    let payload_bytes = serde_json::to_vec(&papss_payload).unwrap();
    let payload_hash = sha256_hex(&payload_bytes);
    let device_id = format!("{}_{}", TEE_DEVICE_ID_PREFIX, "papss-device");

    let secp = Secp256k1::new();
    let secret_key = SecretKey::from_slice(&[0xef; 32]).unwrap();
    let public_key = PublicKey::from_secret_key(&secp, &secret_key);

    let mut hasher = Sha256::new();
    hasher.update(ATTESTATION_SIGNING_DOMAIN);
    hasher.update(payload_hash.as_bytes());
    hasher.update(device_id.as_bytes());
    let msg = Message::from_digest(hasher.finalize().into());
    let sig = secp.sign_ecdsa(&msg, &secret_key);

    let attestation_request = conxian_core::AttestationRequest::Ecdsa(conxian_core::Attestation {
        device_id,
        signature: hex::encode(sig.serialize_compact()),
        payload: payload_hash.clone(),
        public_key: hex::encode(public_key.serialize()),
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settlement/papss")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header(
                    "x-conxian-attestation",
                    serde_json::to_string(&attestation_request).unwrap(),
                )
                .header(
                    "x-conxian-trust-metadata",
                    serde_json::to_string(&trust_metadata).unwrap(),
                )
                .header("Content-Type", "application/json")
                .body(Body::from(payload_bytes))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(
        body["envelope"]["payload"]["transaction_id"],
        "PAPSS-AFRICA-001"
    );
    assert_eq!(body["envelope"]["payload"]["source"], "PAPSS");
}

// ============================================================
// G-B4: Sanctions Blocking Test (SPFS)
// ============================================================

#[tokio::test]
async fn test_ingress_spfs_blocked_by_sanctions() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let spfs_payload = json!({
        "spfs_msg_id": "SPFS-BLOCK-001",
        "amount": 1000000,
        "currency": "RUB"
    });

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let trust_metadata = json!({
        "system": "IBC",
        "trust_tier": "T1",
        "policy": {
            "policy_id": "CON-791",
            "policy_version": "2026-06-01",
            "allowed_systems": []
        },
        "evidence": {
            "source": "unit-test"
        },
        "freshness": {
            "observed_at_epoch_secs": now,
            "max_age_secs": 3600
        }
    });

    let payload_bytes = serde_json::to_vec(&spfs_payload).unwrap();
    let payload_hash = sha256_hex(&payload_bytes);
    let device_id = format!("{}_{}", TEE_DEVICE_ID_PREFIX, "spfs-device");

    let secp = Secp256k1::new();
    let secret_key = SecretKey::from_slice(&[0xaa; 32]).unwrap();
    let public_key = PublicKey::from_secret_key(&secp, &secret_key);

    let mut hasher = Sha256::new();
    hasher.update(ATTESTATION_SIGNING_DOMAIN);
    hasher.update(payload_hash.as_bytes());
    hasher.update(device_id.as_bytes());
    let msg = Message::from_digest(hasher.finalize().into());
    let sig = secp.sign_ecdsa(&msg, &secret_key);

    let attestation_request = conxian_core::AttestationRequest::Ecdsa(conxian_core::Attestation {
        device_id,
        signature: hex::encode(sig.serialize_compact()),
        payload: payload_hash.clone(),
        public_key: hex::encode(public_key.serialize()),
    });

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/settlement/spfs")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .header(
                    "x-conxian-attestation",
                    serde_json::to_string(&attestation_request).unwrap(),
                )
                .header(
                    "x-conxian-trust-metadata",
                    serde_json::to_string(&trust_metadata).unwrap(),
                )
                .header("Content-Type", "application/json")
                .body(Body::from(payload_bytes))
                .unwrap(),
        )
        .await
        .unwrap();

    // Should be FORBIDDEN due to Critical sanctions risk
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body["error"].as_str().unwrap().contains("Critical"));
}

#[tokio::test]
async fn test_admin_routes_unauthorized_rejection() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let endpoints = vec![
        ("/admin/v1/releases/request-approval", "POST"),
        ("/admin/v1/releases/decision", "POST"),
        ("/admin/v1/governance/decision", "POST"),
    ];

    for (uri, method) in endpoints {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .method(method)
                    .header("Content-Type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "Endpoint {} should require authentication",
            uri
        );
    }
}

// ── Admin Endpoint Tests ────────────────────────────────────────────────

#[tokio::test]
async fn admin_release_request_approval_requires_auth() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/request-approval")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "release_id": "v0.1.6",
                        "artifact_hash": "abc123",
                        "environment": "staged",
                        "requester": "ci-bot"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_release_request_approval_rejects_invalid_token() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/request-approval")
                .method("POST")
                .header("Content-Type", "application/json")
                .header("Authorization", "Bearer wrong-token")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "release_id": "v0.1.6",
                        "artifact_hash": "abc123",
                        "environment": "staged",
                        "requester": "ci-bot"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_release_request_approval_succeeds_with_valid_token() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/request-approval")
                .method("POST")
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "release_id": "v0.1.6",
                        "artifact_hash": "abc123",
                        "environment": "staged",
                        "requester": "ci-bot"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["status"], "pending");
    assert!(val["action_id"].as_str().unwrap().starts_with("req-"));
    assert!(val["audit_event_id"]
        .as_str()
        .unwrap()
        .starts_with("audit-"));
}

#[tokio::test]
async fn admin_release_decision_requires_auth() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/decision")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "release_id": "v0.1.6",
                        "decision": "approved",
                        "approver": "alice"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_release_decision_succeeds_with_valid_token() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/releases/decision")
                .method("POST")
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "release_id": "v0.1.6",
                        "decision": "approved",
                        "approver": "alice"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["status"], "approved");
    assert!(val["action_id"].as_str().unwrap().starts_with("dec-"));
}

#[tokio::test]
async fn admin_governance_decision_succeeds_with_valid_token() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/governance/decision")
                .method("POST")
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "proposal_id": "CON-229",
                        "decision": "accepted",
                        "voter": "bob",
                        "signature": "tee-sig-abc123"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["status"], "accepted");
    assert!(val["action_id"].as_str().unwrap().starts_with("gov-"));
    assert!(val["audit_event_id"]
        .as_str()
        .unwrap()
        .starts_with("audit-"));
}

#[tokio::test]
async fn admin_governance_decision_records_rejected_vote() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/admin/v1/governance/decision")
                .method("POST")
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "proposal_id": "CON-400",
                        "decision": "rejected",
                        "voter": "carol",
                        "signature": "eoc-sig-xyz789"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["status"], "rejected");
}

#[tokio::test]
async fn admin_endpoints_reject_malformed_json() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    for uri in &[
        "/admin/v1/releases/request-approval",
        "/admin/v1/releases/decision",
        "/admin/v1/governance/decision",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(*uri)
                    .method("POST")
                    .header("Content-Type", "application/json")
                    .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                    .body(Body::from("not-json"))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert!(
            response.status().is_client_error(),
            "Endpoint {} should reject malformed JSON, got {}",
            uri,
            response.status()
        );
    }
}

#[tokio::test]
async fn test_verify_state_proof_rootstock_fails_closed_without_tx_hash() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let payload = json!({});

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/rootstock/verify")
                .method("POST")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("Content-Type", "application/json")
                .header("x-402-payment", "proof-test")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "rootstock");
    assert_eq!(body["verified"], false);
}

#[tokio::test]
async fn test_get_rootstock_chain_height_fallback() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/chains/rootstock/height")
                .header("Authorization", format!("Bearer {}", TEST_TOKEN))
                .header("x-402-payment", "proof-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["chain"], "rootstock");
    assert_eq!(body["height"], 0);
}

#[tokio::test]
async fn test_submit_fee_report_accepts_market_payload() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    // The store is process-global and this test binary runs tests in parallel,
    // so assert a *delta* rather than an absolute count.
    let before = read_report_totals(&app).await;

    // `generate_protocol_fee_report` filters to the *current* billing period, so
    // the report must carry a current timestamp (the market sends the settlement
    // time). A stale timestamp would be correctly excluded from the report.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // Exactly the body `gateway_client.ts::submitFeeReport` posts (#359).
    let payload = json!({
        "periodStart": now,
        "periodEnd": now,
        "totalSettledSat": "10000",
        "totalFeesSat": "50",
        "effectiveFeeBps": 50,
        "byRail": [{
            "rail": "lightning",
            "count": 1,
            "totalAmountSat": "10000",
            "totalFeeSat": "50",
            "avgFeeBps": 50
        }],
        "byTier": [{ "tier": "Expedient", "count": 1, "totalFeeSat": "50" }],
        "eventCount": 1
    });

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/billing/fee-report")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(body["received"], true);
    assert_eq!(body["records"], 1);

    // The GET aggregates the record just ingested (delta, not absolute).
    let after = read_report_totals(&app).await;
    assert!(after.0 > before.0, "event_count did not grow");
    assert!(
        after.1 >= before.1 + 50,
        "total_fees_sat did not grow by 50"
    );
}

/// Reads `(event_count, total_fees_sat)` from `GET /billing/fee-report`.
async fn read_report_totals(app: &axum::Router) -> (u64, u64) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/billing/fee-report")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    (
        body["event_count"].as_u64().unwrap(),
        body["total_fees_sat"].as_u64().unwrap(),
    )
}

#[tokio::test]
async fn test_submit_fee_report_rejects_malformed_body() {
    let state = Arc::new(RwLock::new(GatewayState::default()));
    let app = setup_app(state);

    // `byRail` missing entirely -> 422 (fail-closed: the client rejects the
    // settlement rather than letting it settle untracked).
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/billing/fee-report")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from("{\"not\":\"a report\"}"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
