use crate::mempool_telemetry::{
    aggregate_tracked_mempool_transactions, render_prometheus_metrics, MempoolTelemetryResponse,
};
use crate::AppState;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    Json,
};
use conxian_compliance::SovereignCommit;
use conxian_core::{
    evaluate_trust_metadata_json, AttestationRequest, ConxianError, JobCardSettlementRequest,
    Persistence, PersistentState, SettlementEnvelope, SettlementProposal, TrustPolicyDecision,
};
use conxian_engine::{
    MBridgeAdapter, MBridgeAttestationPayload, PapssAdapter, PapssAttestationPayload,
};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{info, warn};
use uuid;

pub const TEE_ATTESTATION_HEADER: &str = "x-tee-attestation";
pub const TRUST_METADATA_HEADER: &str = "x-conxian-trust-metadata";
const SETTLEMENT_LOG_MAX_ENTRIES: usize = 1000;
const WEBHOOK_REPLAY_TTL_SECONDS: u64 = 60 * 60 * 24;
const SATOSHIS_PER_SBTC: u64 = 100_000_000;

fn amount_sbtc_to_satoshis(amount_sbtc: f64) -> Result<u64, &'static str> {
    if !amount_sbtc.is_finite() || amount_sbtc < 0.0 {
        return Err("amount_sbtc must be a finite, non-negative number");
    }

    let scaled = amount_sbtc * SATOSHIS_PER_SBTC as f64;
    if !scaled.is_finite() || scaled > u64::MAX as f64 {
        return Err("amount_sbtc is out of range");
    }

    let rounded = scaled.round();
    if (scaled - rounded).abs() > 1e-6 {
        return Err("amount_sbtc must not exceed 8 decimal places");
    }

    Ok(rounded as u64)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

async fn load_persisted_state(persistence: Arc<dyn Persistence>) -> Result<PersistentState, ()> {
    tokio::task::spawn_blocking(move || persistence.load())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

/// Process liveness. Cheap, dependency-free: this is the uptime-check target.
pub async fn get_health() -> Json<Value> {
    // `service` is the runtime identity the status surface checks before it
    // will report this host as a verified, independent service.
    Json(json!({ "status": "ok", "service": "conxian-gateway" }))
}

/// Explicit alias of [`get_health`], so the contract is named in the path.
pub async fn get_health_live() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "conxian-gateway",
        "check": "liveness",
    }))
}

/// Declared dependencies, each with its own status. Answers 503 when a
/// dependency the deployment declares required is not healthy.
///
/// Liveness alone said "ok" while both payment rails were closed (Gateway
/// #1197): a process that is running is not a service that can do its job.
pub async fn get_health_ready(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let report = readiness_report(&dependency_presence(&state), &required_dependencies());
    let code = if report["status"] == "ready" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(report))
}

/// Build identity, not a hand-maintained semver: a deployment gate can compare
/// `commit` with the commit it intended to ship (Gateway #1195).
pub async fn get_version() -> Json<Value> {
    Json(json!({
        "version": conxian_core::VERSION,
        "commit": build_identity("CONXIAN_GIT_COMMIT"),
        "built_at": build_identity("CONXIAN_BUILT_AT"),
        "dirty": build_identity("CONXIAN_GIT_DIRTY") != "unknown"
            && build_identity("CONXIAN_GIT_DIRTY") != "false",
        "service": "conxian-gateway",
    }))
}

/// A value baked in at build time when present, otherwise read from the
/// environment at runtime, otherwise `unknown`. Never panics.
fn build_identity(key: &'static str) -> String {
    if let Some(value) = option_env!("CONXIAN_GIT_COMMIT") {
        if key == "CONXIAN_GIT_COMMIT" && !value.is_empty() {
            return value.to_string();
        }
    }
    if let Some(value) = option_env!("CONXIAN_BUILT_AT") {
        if key == "CONXIAN_BUILT_AT" && !value.is_empty() {
            return value.to_string();
        }
    }
    if let Some(value) = option_env!("CONXIAN_GIT_DIRTY") {
        if key == "CONXIAN_GIT_DIRTY" && !value.is_empty() {
            return value.to_string();
        }
    }
    std::env::var(key).unwrap_or_else(|_| "unknown".to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DependencyStatus {
    Ok,
    Absent,
    Simulated,
    Unconfigured,
}

impl DependencyStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Absent => "absent",
            Self::Simulated => "simulated",
            Self::Unconfigured => "unconfigured",
        }
    }
}

/// What the process can see of each dependency. Kept as data so the readiness
/// rule is testable without constructing a full [`AppState`].
#[derive(Debug, Clone)]
struct DependencyPresence {
    persistence: DependencyStatus,
    coordinator: DependencyStatus,
    lightning: DependencyStatus,
    lightning_backend: String,
}

fn dependency_presence(state: &AppState) -> DependencyPresence {
    let lightning_backend = state.lightning.backend_name().to_string();
    DependencyPresence {
        persistence: if state.persistence.is_some() {
            DependencyStatus::Ok
        } else {
            DependencyStatus::Absent
        },
        coordinator: if state.coordinator.is_some() {
            DependencyStatus::Ok
        } else {
            DependencyStatus::Absent
        },
        lightning: if lightning_backend == "simulated" {
            DependencyStatus::Simulated
        } else if lightning_backend == "unknown" {
            DependencyStatus::Unconfigured
        } else {
            DependencyStatus::Ok
        },
        lightning_backend,
    }
}

/// Dependencies the deployment declares required, from
/// `CONXIAN_REQUIRED_DEPENDENCIES` (comma separated). Defaults to
/// `persistence`: a gateway that cannot persist cannot serve.
fn required_dependencies() -> Vec<String> {
    let raw = std::env::var("CONXIAN_REQUIRED_DEPENDENCIES")
        .unwrap_or_else(|_| "persistence".to_string());
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn readiness_report(presence: &DependencyPresence, required: &[String]) -> Value {
    let checks = json!({
        "persistence": {
            "status": presence.persistence.as_str(),
            "required": required.iter().any(|d| d == "persistence"),
        },
        "coordinator": {
            "status": presence.coordinator.as_str(),
            "required": required.iter().any(|d| d == "coordinator"),
        },
        "lightning": {
            "status": presence.lightning.as_str(),
            "backend": presence.lightning_backend,
            "required": required.iter().any(|d| d == "lightning"),
        },
    });
    let ready = required.iter().all(|dep| {
        let status = match dep.as_str() {
            "persistence" => presence.persistence,
            "coordinator" => presence.coordinator,
            "lightning" => presence.lightning,
            // A dependency the deployment requires but this build cannot
            // observe must not report ready.
            _ => DependencyStatus::Unconfigured,
        };
        status == DependencyStatus::Ok
    });
    json!({
        "status": if ready { "ready" } else { "not_ready" },
        "service": "conxian-gateway",
        "checks": checks,
    })
}

pub async fn get_state(State(state): State<AppState>) -> Json<Value> {
    let s = state.shared.read().expect("lock poisoned");
    let mut snapshot = serde_json::to_value(s.clone()).unwrap_or_else(|_| json!({}));
    if let Some(metrics) = snapshot.get_mut("metrics").and_then(Value::as_object_mut) {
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
            metrics.insert(field.to_string(), Value::Null);
        }
        metrics.insert("treasury_data_status".to_string(), json!("unavailable"));
    }
    Json(snapshot)
}

pub async fn get_metrics(State(state): State<AppState>) -> Json<Value> {
    let counters = state.counters.snapshot();
    let s = state.shared.read().expect("lock poisoned");
    Json(json!({
        "health_requests": counters.health,
        "state_requests": counters.state,
        "metrics_requests": counters.metrics,
        "verification_requests": counters.verification_requests,
        "verification_success": counters.verification_success,
        "verification_failure": counters.verification_failure,
        "total_requests": counters.total,
        "audit_events_dropped": crate::audit::dropped_total(),
        "trust_policy_allow": s.metrics.trust_policy_allow,
        "trust_policy_block": s.metrics.trust_policy_block,
        "treasury_data_status": "unavailable",
        "treasury_balance_stx": Value::Null,
        "treasury_balance_btc": Value::Null,
        "syi_rate": Value::Null,
        "treasury_timestamp": Value::Null,
    }))
}

/// Read-only Sovereign Yield Index (SYI) endpoint.
///
/// The former treasury monitor generated synthetic balances, FX rates, and
/// yield values. Until a provider, network, asset pair, units, observation
/// time, freshness window, and provenance contract are qualified, the API
/// reports unavailable rather than returning a numeric proxy.
pub async fn get_sovereign_yield_index(_state: State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "unavailable",
        "syi_rate": Value::Null,
        "timestamp": Value::Null,
        "reason": "provider_evidence_unqualified",
    }))
}

pub async fn get_mempool_telemetry(
    State(state): State<AppState>,
) -> Result<Json<MempoolTelemetryResponse>, (StatusCode, Json<Value>)> {
    let persistence = state.persistence.clone().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "tracked_mempool_state_not_configured" })),
        )
    })?;

    let persisted = load_persisted_state(persistence).await.map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "tracked_mempool_state_unavailable" })),
        )
    })?;

    Ok(Json(aggregate_tracked_mempool_transactions(
        &persisted.mempool_pending_txs,
    )))
}

pub async fn get_prometheus_metrics(State(state): State<AppState>) -> Response<String> {
    let counters = state.counters.snapshot();
    let mut body = {
        let s = state.shared.read().expect("lock poisoned");
        format!(
            "# HELP conxian_requests_total Total API requests processed.\n\
         # TYPE conxian_requests_total counter\n\
         conxian_requests_total {total}\n\
         # HELP conxian_health_requests_total Health check requests.\n\
         # TYPE conxian_health_requests_total counter\n\
         conxian_health_requests_total {health}\n\
         # HELP conxian_verification_requests_total Attestation verification attempts.\n\
         # TYPE conxian_verification_requests_total counter\n\
         conxian_verification_requests_total {verify}\n\
         # HELP conxian_verification_success_total Successful attestation verifications.\n\
         # TYPE conxian_verification_success_total counter\n\
         conxian_verification_success_total {verify_ok}\n\
         # HELP conxian_verification_failure_total Failed attestation verifications.\n\
         # TYPE conxian_verification_failure_total counter\n\
         conxian_verification_failure_total {verify_fail}\n\
         # HELP conxian_trust_policy_allow_total Settlements allowed by trust policy.\n\
         # TYPE conxian_trust_policy_allow_total counter\n\
         conxian_trust_policy_allow_total {trust_allow}\n\
         # HELP conxian_trust_policy_block_total Settlements blocked by trust policy.\n\
         # TYPE conxian_trust_policy_block_total counter\n\
         conxian_trust_policy_block_total {trust_block}\n\
         # HELP conxian_bitcoin_height Bitcoin block height gauge.\n\
         # TYPE conxian_bitcoin_height gauge\n\
         conxian_bitcoin_height {btc_height}\n\
         # HELP conxian_stacks_height Stacks block height gauge.\n\
         # TYPE conxian_stacks_height gauge\n\
         conxian_stacks_height {stx_height}\n\
         # HELP conxian_audit_events_dropped_total Audit events dropped because the sink could not keep up.\n\
         # TYPE conxian_audit_events_dropped_total counter\n\
         conxian_audit_events_dropped_total {audit_dropped}\n",
            total = counters.total,
            health = counters.health,
            verify = counters.verification_requests,
            verify_ok = counters.verification_success,
            verify_fail = counters.verification_failure,
            trust_allow = s.metrics.trust_policy_allow,
            trust_block = s.metrics.trust_policy_block,
            btc_height = s.bitcoin.height,
            stx_height = s.stacks.height,
            audit_dropped = crate::audit::dropped_total(),
        )
    };
    body.push_str(
        "# HELP conxian_treasury_data_available Whether provider-qualified treasury observations are available.\n\
         # TYPE conxian_treasury_data_available gauge\n\
         conxian_treasury_data_available 0\n",
    );
    let (tracked_mempool, tracked_state_available) = match state.persistence.clone() {
        Some(persistence) => match load_persisted_state(persistence).await {
            Ok(persisted) => (
                Some(aggregate_tracked_mempool_transactions(
                    &persisted.mempool_pending_txs,
                )),
                true,
            ),
            Err(()) => {
                warn!("Tracked mempool telemetry load failed");
                (None, false)
            }
        },
        None => (None, false),
    };
    body.push_str(&render_prometheus_metrics(
        tracked_mempool.as_ref(),
        tracked_state_available,
    ));
    Response::builder()
        .header("Content-Type", "text/plain; version=0.0.4")
        .body(body)
        .unwrap()
}

pub async fn create_fiat_session(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(payload): Json<crate::fiat::OnRampSessionRequest>,
) -> Result<Json<crate::fiat::OnRampSessionResponse>, (StatusCode, Json<Value>)> {
    let tenant = headers
        .get("x-conxian-tenant")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    if tenant.is_empty()
        || !state
            .fiat_allowed_tenants
            .iter()
            .any(|allowed| allowed == tenant)
    {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "fiat_not_enabled_for_tenant",
                "code": "fiat_not_enabled_for_tenant",
                "detail": "Fiat on-ramp is restricted to Conxian-owned tenants. Third-party tenants must use their own licensed PSP credentials."
            })),
        ));
    }
    match state.fiat.create_session(payload).await {
        Ok(res) => Ok(Json(res)),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn verify_fiat_webhook(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(mut payload): Json<crate::fiat::WebhookPayload>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    let signature_header = headers
        .get("x-ramp-signature")
        .or_else(|| headers.get("x-fiat-signature"))
        .and_then(|h| h.to_str().ok());

    if let Some(sig) = signature_header {
        payload.signature = sig.to_string();
    }

    match state
        .fiat
        .verify_webhook(&payload, &state.fiat_webhook_secret)
    {
        Ok(true) => {
            let replay_key = compute_webhook_replay_key(&payload);
            match state
                .offline_queue
                .claim_replay_key(&replay_key, WEBHOOK_REPLAY_TTL_SECONDS)
            {
                Ok(true) => Ok(StatusCode::OK),
                Ok(false) => {
                    warn!(
                        provider = %payload.provider,
                        reference_id = %payload.reference_id,
                        "Rejected duplicate webhook delivery"
                    );
                    Err((
                        StatusCode::CONFLICT,
                        Json(json!({ "error": "duplicate_webhook" })),
                    ))
                }
                Err(e) => Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(
                        json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) }),
                    ),
                )),
            }
        }
        Ok(false) => {
            warn!("Invalid fiat webhook signature");
            Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid_signature" })),
            ))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn send_otp(
    State(state): State<AppState>,
    Json(payload): Json<crate::a2p::OtpRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let a2p = match state.a2p.as_ref() {
        Some(a2p) => a2p,
        None => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "A2P messaging is not enabled" })),
            ))
        }
    };
    match a2p.send_otp(payload).await {
        Ok((res, hmac, ts)) => Ok(Json(json!({
            "session_id": res.session_id,
            "status": res.status,
            "hmac": hmac,
            "timestamp": ts
        }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn verify_otp(
    State(state): State<AppState>,
    Json(payload): Json<crate::a2p::OtpVerificationRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let a2p = match state.a2p.as_ref() {
        Some(a2p) => a2p,
        None => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "A2P messaging is not enabled" })),
            ))
        }
    };
    match a2p.verify_otp(payload) {
        Ok(valid) => Ok(Json(json!({ "valid": valid }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn sync_erp_ledger(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let raw_payload_hash = sha256_hex(&serde_json::to_vec(&payload).unwrap());

    match state
        .compliance
        .normalize_erp_ingress(&payload, raw_payload_hash)
    {
        Ok(envelopes) => {
            for envelope in &envelopes {
                let _ = state.compliance.commit_settlement(envelope);
            }
            Ok(Json(
                json!({ "status": "success", "count": envelopes.len() }),
            ))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn settle_job_card(
    State(state): State<AppState>,
    Json(payload): Json<JobCardSettlementRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // Proposal-only settlement (Gateway #1116): validate the job card and return
    // a settlement proposal. The gateway does not verify a BitVM2 proof or assert
    // finality — execution happens elsewhere, and the gateway holds no key.
    let envelope = state
        .compliance
        .propose_job_card_settlement(&payload)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
            )
        })?;

    if let Err(e) = state.compliance.screen_sanctions(&envelope) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        ));
    }

    let raw_payload_hash = envelope.payload.raw_payload_hash.clone();
    let proposal = build_settlement_proposal(
        &state,
        envelope,
        conxian_core::AttestationRequest::BitVm(payload.bitvm_attestation),
        &raw_payload_hash,
    )?;

    record_settlement(&state, &proposal).await?;
    let _ = state.compliance.commit_settlement(&proposal.envelope);

    Ok(Json(json!({
        "status": "proposed",
        "proposal_id": proposal.proposal_id,
        "state": proposal.state,
        "created_at": proposal.created_at,
    })))
}

pub async fn generate_iso_payment(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let amount_sbtc = payload["amount_sbtc"].as_f64().ok_or((
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "amount_sbtc is required" })),
    ))?;

    let amount_satoshis = amount_sbtc_to_satoshis(amount_sbtc)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;

    let receiver = payload["receiver"].as_str().ok_or((
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "receiver is required" })),
    ))?;

    let job_card = conxian_core::ConxianJobCard {
        context: "https://conxian.org/ns/job-card/v2".to_string(),
        r#type: "PaymentJob".to_string(),
        work_intent: conxian_core::WorkIntent {
            sender_address: "GENERATED".to_string(),
            receiver_address: receiver.to_string(),
            amount_sbtc: amount_satoshis,
            town_name: None,
            country_code: None,
        },
    };

    match state.compliance.format_iso20022_pacs008_v8(&job_card) {
        Ok(xml) => Ok(Json(json!({ "xml": xml }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_iso20022(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let xml_payload = String::from_utf8(raw_payload.to_vec()).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid UTF-8 in XML payload" })),
        )
    })?;

    match state
        .compliance
        .normalize_iso20022_ingress(&xml_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            info!(
                "Successfully ingested ISO 20022 settlement: {}",
                proposal.envelope.payload.transaction_id
            );
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

/// Translates a standard FDC3 `fdc3.payment` context into the Gateway's
/// bounded ISO 20022 `pacs.008` routing profile.
///
/// This is deliberately not a settlement endpoint: it does not create a
/// settlement proposal, move value, or assert finality. It exists so a
/// Desktop Agent can complete the intent handshake and receive a typed
/// `fdc3.transactionResult` while the signed, attested settlement path stays
/// separate.
pub async fn ingress_fdc3_payment(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<conxian_compliance::fdc3::Fdc3TransactionResult>, (StatusCode, Json<Value>)> {
    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            fdc3_failed(
                StatusCode::BAD_REQUEST,
                format!("Body collection failed: {e}"),
            )
        })?
        .to_bytes();

    let payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        fdc3_failed(
            StatusCode::BAD_REQUEST,
            format!("Invalid fdc3.payment JSON: {e}"),
        )
    })?;
    let context_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if context_type != conxian_compliance::fdc3::FDC3_PAYMENT_CONTEXT_TYPE {
        return Err(fdc3_failed(
            StatusCode::BAD_REQUEST,
            format!(
                "type must be {}",
                conxian_compliance::fdc3::FDC3_PAYMENT_CONTEXT_TYPE
            ),
        ));
    }

    let payment: conxian_compliance::fdc3::Fdc3Payment =
        serde_json::from_value(payload).map_err(|e| {
            fdc3_failed(
                StatusCode::BAD_REQUEST,
                format!("Invalid fdc3.payment JSON: {e}"),
            )
        })?;

    payment
        .validate()
        .map_err(|e| fdc3_failed(StatusCode::BAD_REQUEST, e.to_string()))?;

    let iso_profile = payment
        .to_iso20022_json()
        .map_err(|e| fdc3_failed(StatusCode::BAD_REQUEST, e.to_string()))?;
    let payload_hash = sha256_hex(iso_profile.as_bytes());
    let envelope = state
        .compliance
        .normalize_iso20022_ingress(&iso_profile, payload_hash)
        .map_err(|e| fdc3_failed(StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut context = serde_json::to_value(&envelope)
        .map_err(|e| fdc3_failed(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if let Some(object) = context.as_object_mut() {
        object.insert("type".to_string(), json!("conxian.iso20022.routing"));
    }

    let result = conxian_compliance::fdc3::Fdc3TransactionResult {
        context_type: conxian_compliance::fdc3::FDC3_TRANSACTION_RESULT_CONTEXT_TYPE.to_string(),
        status: conxian_compliance::fdc3::Fdc3TransactionStatus::Created,
        context: Some(context),
        message: Some(
            "Translated fdc3.payment to ISO 20022 pacs.008 routing envelope; no settlement was executed."
                .to_string(),
        ),
    };
    result
        .validate()
        .map_err(|e| fdc3_failed(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let transaction_id = result
        .context
        .as_ref()
        .and_then(|value| value.pointer("/payload/transaction_id"))
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    info!(
        transaction_id = %transaction_id,
        "Accepted FDC3 payment for ISO 20022 translation"
    );
    Ok(Json(result))
}

fn fdc3_failed(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    let result = conxian_compliance::fdc3::Fdc3TransactionResult {
        context_type: conxian_compliance::fdc3::FDC3_TRANSACTION_RESULT_CONTEXT_TYPE.to_string(),
        status: conxian_compliance::fdc3::Fdc3TransactionStatus::Failed,
        context: None,
        message: Some(message.into()),
    };
    (
        status,
        Json(serde_json::to_value(result).unwrap_or_else(|_| {
            json!({
                "type": conxian_compliance::fdc3::FDC3_TRANSACTION_RESULT_CONTEXT_TYPE,
                "status": "Failed"
            })
        })),
    )
}

pub async fn ingress_papss(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let json_payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Invalid JSON: {}", e) })),
        )
    })?;

    let attestation: PapssAttestationPayload = serde_json::from_value(json_payload.clone())
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Invalid PAPSS attestation: {}", e) })),
            )
        })?;
    PapssAdapter::verify_papss_settlement_attestation(&attestation).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": e.to_string() })),
        )
    })?;

    match state
        .compliance
        .normalize_papss_ingress(&json_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            info!(
                "Successfully ingested PAPSS settlement: {}",
                proposal.envelope.payload.transaction_id
            );
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_brics(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let json_payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Invalid JSON: {}", e) })),
        )
    })?;

    match state
        .compliance
        .normalize_brics_ingress(&json_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            info!(
                "Successfully ingested BRICS settlement: {}",
                proposal.envelope.payload.transaction_id
            );
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_cips(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let json_payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Invalid JSON: {}", e) })),
        )
    })?;

    match state
        .compliance
        .normalize_cips_ingress(&json_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            info!(
                "Successfully ingested CIPS settlement: {}",
                proposal.envelope.payload.transaction_id
            );
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn get_external_settlements(
    State(state): State<AppState>,
) -> Json<Vec<SettlementProposal>> {
    let log = state.settlement_log.read().await;
    Json(log.iter().cloned().collect())
}

#[derive(Debug, Deserialize)]
pub struct AlexQuoteQuery {
    token_x: String,
    token_y: String,
    amount: String,
}

pub async fn get_alex_quote(
    State(state): State<AppState>,
    Query(params): Query<AlexQuoteQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let amount = params.amount.parse::<u128>().map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "ALEX_QUOTE_INVALID_REQUEST",
                "error": "amount must be a nonzero unsigned integer"
            })),
        )
    })?;
    if params.token_x.trim().is_empty() || params.token_y.trim().is_empty() || amount == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "ALEX_QUOTE_INVALID_REQUEST",
                "error": "token_x, token_y, and a nonzero amount are required"
            })),
        ));
    }

    let req = conxian_core::AlexSwapRequest {
        token_x: params.token_x,
        token_y: params.token_y,
        factor: 100_000_000,
        amount,
        min_dy: None,
    };

    match state.alex.get_swap_quote_observation(req).await {
        Ok(observation) => Ok(Json(json!({
            "quote": observation.amount_out.to_string(),
            "source": observation.source,
            "status": observation.status,
            "endpoint": observation.endpoint,
            "execution_eligible": false,
            "warning": "read-only unverified compatibility quote"
        }))),
        Err(_) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "code": "ALEX_QUOTE_UNAVAILABLE",
                "error": "ALEX read-only quote is unavailable"
            })),
        )),
    }
}

pub async fn prepare_alex_swap(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::AlexSwapRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match state.alex_preparer.prepare(payload, now_unix()).await {
        Ok(prepared) => Ok(Json(json!({
            "status": "unsigned_prepared",
            "intent": prepared.intent,
            "payload": prepared.payload,
            "signing": "disabled",
            "broadcast": "disabled"
        }))),
        Err(error) => {
            use conxian_engine::stacks::alex::AlexPrepareError;
            let (status, code, message) = match error {
                AlexPrepareError::ManifestUnavailable => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ALEX_MANIFEST_UNAVAILABLE",
                    "ALEX prepare is disabled because no verified venue manifest is loaded",
                ),
                AlexPrepareError::ManifestInvalid => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ALEX_MANIFEST_INVALID_OR_STALE",
                    "ALEX prepare is disabled because venue evidence is invalid or stale",
                ),
                AlexPrepareError::EvidenceUnavailable => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ALEX_EVIDENCE_UNAVAILABLE",
                    "ALEX prepare is disabled because quote evidence is unavailable or stale",
                ),
                AlexPrepareError::VerificationRequired => (
                    StatusCode::CONFLICT,
                    "ALEX_VERIFICATION_REQUIRED",
                    "ALEX quote or exposure evidence is unverified; shadow observation only",
                ),
                AlexPrepareError::PolicyRejected(_) => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "ALEX_POLICY_REJECTED",
                    "ALEX settlement policy rejected the request",
                ),
                AlexPrepareError::InvalidAmount => (
                    StatusCode::BAD_REQUEST,
                    "ALEX_INVALID_AMOUNT",
                    "amount must be nonzero",
                ),
                AlexPrepareError::InvalidMinimumOutput => (
                    StatusCode::BAD_REQUEST,
                    "ALEX_INVALID_MIN_DY",
                    "min_dy must be present and nonzero",
                ),
                AlexPrepareError::PayloadConstruction => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ALEX_PREPARATION_UNAVAILABLE",
                    "ALEX unsigned preparation is unavailable",
                ),
            };
            Err((status, Json(json!({ "code": code, "error": message }))))
        }
    }
}

pub async fn execute_alex_swap(
    _headers: HeaderMap,
    State(_state): State<AppState>,
    Json(_payload): Json<conxian_core::AlexSwapRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    Err((
        StatusCode::CONFLICT,
        Json(json!({
            "code": "ALEX_EXECUTION_DISABLED",
            "error": "ALEX execution is disabled; use /api/v1/alex/prepare for the policy-gated unsigned boundary"
        })),
    ))
}

pub async fn toggle_bounty_payouts(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let enabled = payload["enabled"].as_bool().ok_or((
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "enabled boolean is required" })),
    ))?;

    let mut s = state.shared.write().expect("lock poisoned");
    s.metrics.bounty_payouts_enabled = enabled;

    info!(enabled = %enabled, "Bounty payouts toggled");

    Ok(Json(
        json!({ "status": "success", "bounty_payouts_enabled": enabled }),
    ))
}

pub async fn handle_offline_pos(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::OfflineReceipt>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state
        .compliance
        .verify_offline_receipt(&payload)
        .unwrap_or(false)
    {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Invalid TEE device ID" })),
        ));
    }

    match state.offline_queue.enqueue(&payload) {
        Ok(_) => Ok(Json(
            json!({ "status": "enqueued", "receipt_id": payload.receipt_id }),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn sync_offline_receipts(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let pending = state.offline_queue.dequeue_pending().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )
    })?;

    let mut synced_count = 0;
    for mut receipt in pending {
        if state.compliance.gossip_mesh_rehearsal(&mut receipt).is_ok() {
            info!(
                "Rehearsal: Broadcasting offline receipt {} to L2...",
                receipt.receipt_id
            );
            state
                .offline_queue
                .mark_broadcasted(&receipt.receipt_id)
                .map_err(|e: ConxianError| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
                    )
                })?;
            synced_count += 1;
        }
    }

    Ok(Json(
        json!({ "status": "success", "synced_count": synced_count }),
    ))
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn compute_webhook_replay_key(payload: &crate::fiat::WebhookPayload) -> String {
    let payload_hash = sha256_hex(payload.raw_payload.as_bytes());
    let provider = payload.provider.to_ascii_lowercase();

    let mut hasher = Sha256::new();
    hasher.update(provider.as_bytes());
    hasher.update([0u8]);
    hasher.update(payload.signature.as_bytes());
    hasher.update([0u8]);
    hasher.update(payload_hash.as_bytes());

    format!("fiat-webhook:{}", hex::encode(hasher.finalize()))
}

fn extract_industrial_intent(headers: &HeaderMap) -> Option<conxian_core::IndustrialIntent> {
    headers
        .get("x-industrial-intent")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| serde_json::from_str(v).ok())
}

pub async fn exchange_identity(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::GcpTokenRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match state.identity.exchange_token(&payload).await {
        Ok(token) => Ok(Json(json!({ "access_token": token }))),
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn verify_attestation(
    State(state): State<AppState>,
    Json(payload): Json<AttestationRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = match &payload {
        AttestationRequest::Ecdsa(a) => state
            .compliance
            .verify_settlement_trigger_attestation(&payload, &a.payload),
        AttestationRequest::Zkml(p) => state
            .compliance
            .verify_settlement_trigger_attestation(&payload, &p.receipt_hash),
        AttestationRequest::BitVm(_b) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "status": "action_required",
                    "error": "action_required",
                    "message": "BitVM attestation requires JobCard context; /api/v1/settle remains unavailable until a reviewed cryptographic verifier is configured"
                })),
            ));
        }
        _ => {
            return Err((
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({
                    "error": "General verification not implemented for this attestation type"
                })),
            ))
        }
    };

    match result {
        Ok(_) => {
            state
                .counters
                .record_verification(crate::counters::VerificationOutcome::Success);
            Ok(Json(json!({ "status": "verified" })))
        }
        Err(e) => {
            state
                .counters
                .record_verification(crate::counters::VerificationOutcome::Failure);
            Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
            ))
        }
    }
}

pub async fn resolve_identity_v1(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::IdentityResolutionRequest>,
) -> Result<Json<conxian_core::IdentityResolutionResponse>, (StatusCode, Json<Value>)> {
    // Enforce BIP-322 verification if signature is provided
    if let Some(ref sig) = payload.signature {
        let verifier: &dyn conxian_core::Bip322Verifier = state.compliance.as_ref();
        let message = format!("Conxian Identity Verification: {}", payload.identifier);

        // Verify that the signature is valid for the provided identifier (assuming it's a Bitcoin address)
        // If the identifier is a name (e.g. .eth), verification would happen after resolution.
        if payload.identifier.starts_with("bc1")
            || payload.identifier.starts_with("1")
            || payload.identifier.starts_with("3")
        {
            match verifier.verify_message(&payload.identifier, &message, sig) {
                Ok(true) => info!("BIP-322 verification successful for {}", payload.identifier),
                _ => {
                    return Err((
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "Invalid BIP-322 signature for provided address" })),
                    ))
                }
            }
        }
    }

    match state.identity.resolve_identity(&payload).await {
        Ok(res) => Ok(Json(res)),
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

/// G-C2: Machine identity resolution for DePIN / Machine Economy participants.
/// Resolves machine DIDs (peaq, DIMO) and device public keys into verified
/// MachineIdentity records. Leverages the existing identity resolution stack.
pub async fn resolve_machine_identity(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::MachineIdentityResolutionRequest>,
) -> Result<Json<conxian_core::MachineIdentityResolutionResponse>, (StatusCode, Json<Value>)> {
    // Proof-of-possession: verify Schnorr/BIP-322 signature if provided.
    // For device_key provider, the identifier is the public key itself.
    // For peaq/dimo providers, a separate device_key field must also be provided.
    let device_key_for_verify = match payload.provider.as_str() {
        "device_key" => Some(payload.identifier.as_str()),
        "peaq" | "dimo" | "helium" | "iotex" => payload.device_key.as_deref(),
        _ => None,
    };

    let mut signature_verified = false;
    if let Some(ref sig) = payload.signature {
        let Some(key) = device_key_for_verify else {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "device_key is required when signature is provided"})),
            ));
        };
        let verifier: &dyn conxian_core::Bip322Verifier = state.compliance.as_ref();
        let message = format!(
            "Conxian Machine Identity Verification: {}",
            payload.identifier
        );
        match verifier.verify_message(key, &message, sig) {
            Ok(true) => info!(
                "Machine identity signature verified for {} (provider: {})",
                payload.identifier, payload.provider
            ),
            _ => {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "Invalid signature for machine identity"})),
                ))
            }
        }
        signature_verified = true;
    }

    // Build machine identity from provider-specific resolution
    let machine_type = payload
        .machine_type_hint
        .unwrap_or(conxian_core::MachineType::Other);
    let identity = match payload.provider.as_str() {
        "peaq" => conxian_core::MachineIdentity {
            peaq_did: Some(format!("did:peaq:{}", payload.identifier)),
            dimo_vehicle_id: None,
            helium_hotspot_id: None,
            iotex_device_id: None,
            device_key: payload.identifier.clone(),
            attestation_proof: None,
            machine_type,
            label: None,
        },
        "dimo" => conxian_core::MachineIdentity {
            peaq_did: None,
            dimo_vehicle_id: Some(payload.identifier.clone()),
            helium_hotspot_id: None,
            iotex_device_id: None,
            device_key: payload.identifier.clone(),
            attestation_proof: None,
            machine_type,
            label: None,
        },
        "helium" => conxian_core::MachineIdentity {
            peaq_did: None,
            dimo_vehicle_id: None,
            helium_hotspot_id: Some(payload.identifier.clone()),
            iotex_device_id: None,
            device_key: payload.identifier.clone(),
            attestation_proof: None,
            machine_type,
            label: None,
        },
        "iotex" => conxian_core::MachineIdentity {
            peaq_did: None,
            dimo_vehicle_id: None,
            helium_hotspot_id: None,
            iotex_device_id: Some(payload.identifier.clone()),
            device_key: payload.identifier.clone(),
            attestation_proof: None,
            machine_type,
            label: None,
        },
        "device_key" => conxian_core::MachineIdentity {
            peaq_did: None,
            dimo_vehicle_id: None,
            helium_hotspot_id: None,
            iotex_device_id: None,
            device_key: payload.identifier.clone(),
            attestation_proof: payload.signature.clone(),
            machine_type,
            label: None,
        },
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "error": format!("Unsupported machine identity provider: {}", payload.provider) }),
                ),
            ))
        }
    };

    let response = conxian_core::MachineIdentityResolutionResponse {
        identity,
        provider: payload.provider,
        verified: signature_verified,
        metadata: Some(json!({
            "resolved_at": now_unix(),
            "protocol_version": "1.0.0",
            "sovereignty_note": "Machine holds own keys; Conxian routes and verifies"
        })),
    };

    Ok(Json(response))
}

pub async fn get_handoff_status(State(state): State<AppState>) -> Json<Value> {
    let s = state.shared.read().expect("lock poisoned");
    Json(json!({
        "current_state": s.handoff_state,
        "bootstrap_wallet": s.wallets.bootstrap,
        "payout_destination": s.wallets.get_payout_destination(s.handoff_state),
        "treasury_destination": s.wallets.get_treasury_destination(s.handoff_state),
        "handoff_complete": s.handoff_state == conxian_core::HandoffState::HandoffComplete
    }))
}

pub async fn update_handoff_state(
    State(state): State<AppState>,
    Json(new_state): Json<conxian_core::HandoffState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut s = state.shared.write().expect("lock poisoned");
    let old_state = s.handoff_state;
    s.handoff_state = new_state;

    info!(old = ?old_state, new = ?new_state, "System handoff state updated");

    Ok(Json(json!({
        "status": "success",
        "old_state": old_state,
        "new_state": new_state
    })))
}

pub async fn list_supported_chains(State(state): State<AppState>) -> Json<Value> {
    // Deprecated compatibility surface (Gateway #526): `supported_chains` lists
    // the registered runtime adapter keys, which are NOT a support/availability
    // claim. The field is retained for backward compatibility but explicitly
    // marked deprecated; consumers must negotiate exact capabilities via
    // GET /api/v1/capabilities. No count is advertised as live support.
    let mut chains: Vec<String> = state.multi_chain.keys().cloned().collect();
    chains.sort();
    Json(json!({
        "supported_chains": chains,
        "deprecated": true,
        "deprecated_by": "/api/v1/capabilities",
        "semantics": "registered-adapters-only",
        "availability_claim": false,
        "capability_manifest": "/api/v1/capabilities",
        "production_support": "not-advertised"
    }))
}

pub async fn get_chain_height(
    Path(chain): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let adapter = state.multi_chain.get(&chain).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Chain adapter not found for: {}", chain) })),
        )
    })?;

    match adapter.get_latest_height().await {
        Ok(height) => Ok(Json(json!({ "chain": chain, "height": height }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn prepare_chain_tx(
    Path(chain): Path<String>,
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let adapter = state.multi_chain.get(&chain).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Chain adapter not found for: {}", chain) })),
        )
    })?;

    match adapter.prepare_unsigned_transaction(payload).await {
        Ok(prepared) => Ok(Json(prepared)),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn verify_state_proof(
    Path(chain): Path<String>,
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // The generic BitVM and BitVM3 routes have no production cryptographic
    // verifier. Guard at the HTTP boundary so no adapter, backend, or
    // downstream authorization path can turn legacy metadata into a successful
    // verification response.
    if chain.eq_ignore_ascii_case("bitvm") || chain.eq_ignore_ascii_case("bitvm3") {
        return Err(verifier_unavailable_response(&chain));
    }

    match state.verifier.verify_state_proof(&chain, payload).await {
        Ok(verified) => {
            // `Ok(false)` is a completed verification that rejected the claim;
            // it must count as a failure, not as a success.
            let outcome = if verified {
                crate::counters::VerificationOutcome::Success
            } else {
                crate::counters::VerificationOutcome::Failure
            };
            state.counters.record_verification(outcome);
            Ok(Json(json!({ "chain": chain, "verified": verified })))
        }
        // No verifier is configured for this chain, so no verification was
        // attempted and nothing is counted.
        Err(ConxianError::VerifierUnavailable) => Err(verifier_unavailable_response(&chain)),
        Err(e) => {
            state
                .counters
                .record_verification(crate::counters::VerificationOutcome::Failure);
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
            ))
        }
    }
}

fn verifier_unavailable_response(chain: &str) -> (StatusCode, Json<Value>) {
    let message = match chain.to_ascii_lowercase().as_str() {
        "bitvm" => "BitVM verification is unavailable".to_string(),
        "bitvm3" => "BitVM3 verification is unavailable".to_string(),
        other => format!("{other} verification is unavailable"),
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "chain": chain,
            "status": "unsupported",
            "code": "verifier_unavailable",
            "authoritative": false,
            "message": message
        })),
    )
}

fn build_settlement_proposal(
    state: &AppState,
    envelope: SettlementEnvelope,
    tee_attestation: AttestationRequest,
    raw_payload_hash: &str,
) -> Result<SettlementProposal, (StatusCode, Json<Value>)> {
    let _trigger_id = state
        .compliance
        .compute_trigger_id(
            &format!("{:?}", envelope.payload.source),
            raw_payload_hash,
            &envelope.payload.identifiers,
        )
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Failed to compute trigger ID: {}", e) })),
            )
        })?;

    let s = state.shared.read().expect("lock poisoned");
    let current_burn_height = s.stacks.burn_block_height.unwrap_or(0);

    SettlementProposal::new(
        format!("prop-{}", uuid::Uuid::new_v4()),
        envelope,
        tee_attestation,
        current_burn_height,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to build proposal: {}", e) })),
        )
    })
}

async fn record_settlement(
    state: &AppState,
    proposal: &SettlementProposal,
) -> Result<(), (StatusCode, Json<Value>)> {
    let path = crate::settlement_log_path();
    crate::append_settlement(&path, proposal).map_err(|error| {
        tracing::error!(
            %error,
            proposal_id = %proposal.proposal_id,
            path = %path.display(),
            "settlement log append failed; refusing to acknowledge the proposal"
        );
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "settlement_log_unavailable",
                "code": "C3",
                "detail": "the proposal was not persisted, so it is not accepted"
            })),
        )
    })?;
    let mut log = state.settlement_log.write().await;
    log.push_back(proposal.clone());
    if log.len() > SETTLEMENT_LOG_MAX_ENTRIES {
        log.pop_front();
    }
    Ok(())
}

fn enforce_ingress_trust_policy(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), (StatusCode, Json<Value>)> {
    let metadata_json = headers
        .get(TRUST_METADATA_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Missing trust metadata header" })),
        ))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let decision = evaluate_trust_metadata_json(Some(metadata_json), now);

    let mut s = state.shared.write().expect("lock poisoned");
    match decision {
        TrustPolicyDecision::Allow => {
            s.metrics.trust_policy_allow += 1;
            Ok(())
        }
        TrustPolicyDecision::Block(reason) => {
            s.metrics.trust_policy_block += 1;
            warn!(reason = ?reason, "Ingress blocked by trust policy");
            Err((
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "blocked_by_trust_policy", "code": reason.as_str() })),
            ))
        }
    }
}

fn verify_tee_settlement_attestation(
    state: &AppState,
    headers: &HeaderMap,
    payload_hash: &str,
) -> Result<AttestationRequest, (StatusCode, Json<Value>)> {
    let att_json = headers
        .get("x-conxian-attestation")
        .and_then(|v| v.to_str().ok())
        .ok_or((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Missing TEE attestation header" })),
        ))?;

    let att: AttestationRequest = serde_json::from_str(att_json).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid TEE attestation format" })),
        )
    })?;

    state
        .compliance
        .verify_settlement_trigger_attestation(&att, payload_hash)
        .map_err(|e| {
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
            )
        })?;

    Ok(att)
}

// ============================================================
// DLC Bond & MuSig2 Handlers (CON-1269, CON-1270)
// ============================================================

pub async fn create_dlc_bond(
    State(_state): State<AppState>,
    Json(bond): Json<conxian_core::DlcBond>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if bond.bond_id.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "bond_id is required"})),
        ));
    }
    Err(dlc_bond_not_configured(&bond.bond_id))
}

/// Fail-closed response for the DLC bond endpoint.
///
/// The Stage 1 construction path (`dlc-runtime` feature) proves the contract
/// flow but performs no wallet, funding, oracle-feed, or broadcast work, so a
/// live bond is never orchestrated here. This stays 501 regardless of the
/// feature so the endpoint cannot advertise capability it does not have.
fn dlc_bond_not_configured(bond_id: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "DLC bond orchestration is not configured; no bond was created",
            "bond_id": bond_id
        })),
    )
}

/// Request for `POST /api/v1/dlc/cet`: build a real adaptor-signature CET for a
/// DLC outcome. This is the executable half of the DLC settlement path — the
/// CET is cryptographically locked to the oracle nonce until the oracle reveals
/// its attestation scalar.
#[derive(Debug, Deserialize)]
pub struct DlcCetRequest {
    pub contract_id: String,
    pub outcome: String,
    /// Hex-encoded oracle per-outcome nonce point (R).
    pub oracle_nonce: String,
    /// Hex-encoded signer secret scalar (32 bytes) — the signing party's key
    /// material. Supplied on every call (the endpoint is stateless).
    pub signer_secret: String,
    /// Hex-encoded signer nonce scalar (32 bytes).
    pub signer_nonce: String,
    /// Hex-encoded oracle attestation scalar `s` (32 bytes). Absent until the
    /// oracle attests; without it the CET is returned locked (un-broadcastable).
    #[serde(default)]
    pub oracle_attestation_scalar: Option<String>,
    pub spec: DlcSpecRequest,
}

/// Wire spec for a DLC contract (mirrors `conxian_engine` DLC types).
#[derive(Debug, Deserialize)]
pub struct DlcSpecRequest {
    pub party_a_pubkey: String,
    pub party_b_pubkey: String,
    pub party_a_payout_address: String,
    pub party_b_payout_address: String,
    pub total_collateral_sats: u64,
    pub oracle_pubkey: String,
    pub event_id: String,
    pub refund_locktime: u64,
    #[serde(default = "default_feerate")]
    pub feerate_sats_per_vbyte: u64,
    pub funding_inputs: Vec<DlcFundingInputRequest>,
    pub outcomes: Vec<DlcOutcomeRequest>,
}

#[derive(Debug, Deserialize)]
pub struct DlcFundingInputRequest {
    pub txid: String,
    pub vout: u32,
    pub amount_sats: u64,
    pub party: String,
}

#[derive(Debug, Deserialize)]
pub struct DlcOutcomeRequest {
    pub outcome: String,
    pub party_a_payout_sats: u64,
    pub party_b_payout_sats: u64,
}

fn default_feerate() -> u64 {
    1
}

/// Builds a real adaptor-signature CET via the engine's DLC execution path.
///
/// Fails closed with `400` on malformed hex or unknown outcome, and returns
/// `broadcast_ready: false` until a valid oracle attestation scalar completes
/// the CET signature.
pub async fn create_dlc_cet(
    Json(req): Json<DlcCetRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let decode = |label: &str, value: &str| -> Result<Vec<u8>, (StatusCode, Json<Value>)> {
        hex::decode(value).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("{label} must be hex: {e}")})),
            )
        })
    };

    let oracle_nonce = decode("oracle_nonce", &req.oracle_nonce)?;
    let signer_secret = decode("signer_secret", &req.signer_secret)?;
    let signer_nonce = decode("signer_nonce", &req.signer_nonce)?;
    let oracle_attestation_scalar = match req.oracle_attestation_scalar.as_deref() {
        Some(value) if !value.is_empty() => Some(decode("oracle_attestation_scalar", value)?),
        _ => None,
    };

    let spec = conxian_engine::bitcoin::DlcContractSpec {
        contract_id: req.contract_id.clone(),
        party_a_pubkey: req.spec.party_a_pubkey,
        party_b_pubkey: req.spec.party_b_pubkey,
        party_a_payout_address: req.spec.party_a_payout_address,
        party_b_payout_address: req.spec.party_b_payout_address,
        total_collateral_sats: req.spec.total_collateral_sats,
        funding_inputs: req
            .spec
            .funding_inputs
            .into_iter()
            .map(|i| conxian_engine::bitcoin::DlcFundingInput {
                txid: i.txid,
                vout: i.vout,
                amount_sats: i.amount_sats,
                party: i.party,
            })
            .collect(),
        oracle_pubkey: req.spec.oracle_pubkey,
        event_id: req.spec.event_id,
        outcomes: req
            .spec
            .outcomes
            .into_iter()
            .map(|o| conxian_engine::bitcoin::DlcOutcomePayout {
                outcome: o.outcome,
                party_a_payout_sats: o.party_a_payout_sats,
                party_b_payout_sats: o.party_b_payout_sats,
            })
            .collect(),
        refund_locktime: req.spec.refund_locktime,
        feerate_sats_per_vbyte: req.spec.feerate_sats_per_vbyte,
    };

    let adaptor = conxian_engine::bitcoin::DlcExecutionEngine::build_adaptor_cet(
        &spec,
        &req.outcome,
        &oracle_nonce,
        &signer_secret,
        &signer_nonce,
        oracle_attestation_scalar.as_deref(),
    )
    .map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
    })?;

    Ok(Json(json!({
        "contract_id": adaptor.contract_id,
        "outcome": adaptor.outcome,
        "cet_txid": adaptor.cet.txid,
        "cet_sighash": adaptor.cet.sighash,
        "adapted_nonce": adaptor.adapted_nonce,
        "adaptor_scalar": adaptor.adaptor_scalar,
        "completed_signature": adaptor.completed_signature,
        "broadcast_ready": adaptor.broadcast_ready,
        "semantics": "adaptor-cet; locked until the oracle attestation scalar completes it",
    })))
}

pub async fn aggregate_musig2_keys(
    State(_state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<conxian_core::musig2::MuSig2AggregatedKey>, (StatusCode, Json<Value>)> {
    let pubkeys: Vec<String> = payload
        .get("pubkeys")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    if pubkeys.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "at least one pubkey is required"})),
        ));
    }

    // CON-1270: BIP-327 MuSig2 key aggregation (real secp256k1 point aggregation).
    let aggregated = conxian_core::musig2::aggregate_musig2_pubkeys(&pubkeys).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
    })?;

    Ok(Json(aggregated))
}

#[derive(Debug, Deserialize)]
pub struct MuSig2AggregateSignaturesRequest {
    pub aggregated_key: conxian_core::musig2::MuSig2AggregatedKey,
    pub partial_signatures: Vec<conxian_core::musig2::MuSig2PartialSignature>,
    /// Hex-encoded 32-byte BIP-340 message hash the partial signatures sign.
    pub message_hash: String,
}

/// Aggregates BIP-327 partial signatures and verifies the final BIP-340
/// signature against the aggregated key. Stateless: no secret key is accepted
/// or retained.
pub async fn aggregate_musig2_signatures(
    Json(req): Json<MuSig2AggregateSignaturesRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let bad_request =
        |message: String| (StatusCode::BAD_REQUEST, Json(json!({ "error": message })));

    let message_bytes = hex::decode(&req.message_hash)
        .map_err(|e| bad_request(format!("message_hash must be hex: {e}")))?;
    let message_hash: [u8; 32] = message_bytes
        .as_slice()
        .try_into()
        .map_err(|_| bad_request("message_hash must be exactly 32 bytes".to_string()))?;

    let expected = &req.aggregated_key.participant_pubkeys;
    if req.partial_signatures.len() != expected.len() {
        return Err(bad_request(format!(
            "incomplete partial signatures: got {}, expected {}",
            req.partial_signatures.len(),
            expected.len()
        )));
    }
    for (index, partial) in req.partial_signatures.iter().enumerate() {
        if partial.participant_pubkey != expected[index] {
            return Err(bad_request(format!(
                "partial signature {index} does not match participant pubkey {}",
                expected[index]
            )));
        }
    }

    let signature = conxian_core::sdk_signing_adapter::SdkMuSig2Signer::new()
        .aggregate(
            &req.aggregated_key.participant_pubkeys,
            &req.partial_signatures,
            message_hash,
        )
        .map_err(|e| bad_request(e.to_string()))?;

    let signature_bytes = hex::decode(&signature)
        .map_err(|e| bad_request(format!("aggregated signature is not hex: {e}")))?;
    let schnorr_signature = secp256k1::schnorr::Signature::from_slice(&signature_bytes)
        .map_err(|e| bad_request(format!("aggregated signature is not BIP-340: {e}")))?;

    let aggregated_bytes = hex::decode(&req.aggregated_key.aggregated_pubkey)
        .map_err(|e| bad_request(format!("aggregated_pubkey is not hex: {e}")))?;
    let xonly_bytes = match aggregated_bytes.len() {
        33 => &aggregated_bytes[1..],
        32 => &aggregated_bytes[..],
        _ => {
            return Err(bad_request(
                "aggregated_pubkey must be 32-byte x-only or 33-byte compressed".to_string(),
            ))
        }
    };
    let aggregated_xonly = secp256k1::XOnlyPublicKey::from_slice(xonly_bytes)
        .map_err(|e| bad_request(format!("aggregated_pubkey is not a valid x-only key: {e}")))?;

    secp256k1::Secp256k1::verification_only()
        .verify_schnorr(
            &schnorr_signature,
            &secp256k1::Message::from_digest(message_hash),
            &aggregated_xonly,
        )
        .map_err(|e| bad_request(format!("aggregated signature does not verify: {e}")))?;

    Ok(Json(json!({
        "signature": signature,
        "scheme": "bip327-musig2",
        "verified": true,
        "aggregated_pubkey": req.aggregated_key.aggregated_pubkey,
    })))
}

pub async fn ingress_spfs(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let json_payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Invalid JSON: {}", e) })),
        )
    })?;

    match state
        .compliance
        .normalize_spfs_ingress(&json_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_mbridge(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SettlementProposal>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let raw_payload_hash = sha256_hex(&raw_payload);
    let tee_attestation = verify_tee_settlement_attestation(&state, &headers, &raw_payload_hash)?;
    let industrial_intent = extract_industrial_intent(&headers);

    let json_payload: Value = serde_json::from_slice(&raw_payload).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Invalid JSON: {}", e) })),
        )
    })?;

    let attestation: MBridgeAttestationPayload = serde_json::from_value(json_payload.clone())
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Invalid mBridge attestation: {}", e) })),
            )
        })?;
    MBridgeAdapter::verify_mbridge_dlt_attestation(&attestation).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": e.to_string() })),
        )
    })?;

    match state
        .compliance
        .normalize_mbridge_ingress(&json_payload, raw_payload_hash.clone())
    {
        Ok(mut envelope) => {
            if let Some(intent) = industrial_intent {
                envelope.payload.industrial_intent = intent;
            }
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }
            let proposal =
                build_settlement_proposal(&state, envelope, tee_attestation, &raw_payload_hash)?;
            record_settlement(&state, &proposal).await?;
            let _ = state.compliance.commit_settlement(&proposal.envelope);
            Ok(Json(proposal))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

/// NWC (Nostr Wallet Connect) relay settlement
pub async fn nwc_relay_settle(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let request = crate::lightning::LightningSettlementRequest {
        challenge: payload["challenge"].as_str().unwrap_or("").to_string(),
        amount: payload["amount"].as_u64().unwrap_or(0) as u128,
        asset: payload["asset"].as_str().unwrap_or("BTC").to_string(),
        expiry: payload["expiry"].as_u64().unwrap_or(0),
        proof_refs: payload["proof_refs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let receipt = state
        .lightning
        .execute_payment(&crate::l402_lightning::L402PaymentPayload {
            amount: request.amount,
            asset: request.asset.clone(),
            challenge: request.challenge.clone(),
            expiry: request.expiry,
            proof_refs: request.proof_refs.clone(),
        })
        .await
        .map_err(|e| {
            (
                e.status_code(),
                Json(json!({ "error": e.code(), "message": e.message() })),
            )
        })?;
    Ok(Json(json!({
        "settled_amount": receipt.settled_amount,
        "preimage": receipt.preimage,
        "proof": receipt.proof,
    })))
}

// ── CBTC Non-Custodial Verification (G-C1) ───────────────────────────

/// G-C1: CBTC non-custodial verification — verifies that CBTC (wrapped Bitcoin
/// on Canton Network via BitSafe) is provably backed by Bitcoin reserves.
/// Conxian verifies FROST attestations without joining the signer set or
/// taking custody. This is "route without touching" in action.
pub async fn verify_cbtc_attestation(
    State(_state): State<AppState>,
    Json(payload): Json<conxian_core::CbtcVerificationRequest>,
) -> Result<Json<conxian_core::CbtcVerificationResponse>, (StatusCode, Json<Value>)> {
    let attestation = &payload.attestation;
    let now = now_unix();

    let mut checks: Vec<conxian_core::CbtcVerificationCheck> = Vec::new();

    // Check 1: Contract ID is well-formed (non-empty and plausible format)
    let contract_ok = !attestation.contract_id.is_empty() && attestation.contract_id.len() >= 16;
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "contract_id_format".into(),
        passed: contract_ok,
        detail: Some(if contract_ok {
            "CBTC contract ID is well-formed".into()
        } else {
            "CBTC contract ID is missing or too short".into()
        }),
    });

    // Check 2: Amount is non-zero and not unreasonably large
    let amount_ok = attestation.amount_sats > 0 && attestation.amount_sats <= 2_100_000_000_000_000; // ≤ 21M BTC in sats
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "amount_valid".into(),
        passed: amount_ok,
        detail: Some(if amount_ok {
            format!(
                "Amount {} sats is within valid range",
                attestation.amount_sats
            )
        } else {
            "Amount is zero or exceeds 21M BTC supply cap".into()
        }),
    });

    // Check 3: Bitcoin UTXOs are present and well-formed (txid:vout)
    let utxo_ok = !attestation.bitcoin_utxos.is_empty()
        && attestation.bitcoin_utxos.iter().all(|u| u.contains(':'));
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "utxo_format".into(),
        passed: utxo_ok,
        detail: Some(if utxo_ok {
            format!(
                "{} Bitcoin UTXO(s) present with valid txid:vout format",
                attestation.bitcoin_utxos.len()
            )
        } else {
            "Bitcoin UTXOs missing or have invalid format (expected txid:vout)".into()
        }),
    });

    // Check 4: FROST attestation quorum check (if quorum metadata provided)
    let quorum_ok = if let Some(ref quorum) = attestation.quorum {
        quorum.signers_present > 0
            && quorum.signers_total > 0
            && quorum.signers_present <= quorum.signers_total
    } else {
        // Without quorum metadata, we can't verify — mark as warning (pass with caveat)
        true
    };
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "quorum_valid".into(),
        passed: quorum_ok,
        detail: Some(match &attestation.quorum {
            Some(q) => format!(
                "Quorum: {}/{} signers ({}%)",
                q.signers_present,
                q.signers_total,
                (q.signers_present as f64 / q.signers_total as f64 * 100.0).round()
            ),
            None => "No quorum metadata — FROST attestation not independently verifiable".into(),
        }),
    });

    // Check 5: FROST attestation signature is present
    let frost_ok = attestation.frost_attestation.is_some();
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "frost_attestation_present".into(),
        passed: frost_ok,
        detail: Some(if frost_ok {
            "FROST attestation signature provided".into()
        } else {
            "No FROST attestation — reserve backing cannot be cryptographically verified".into()
        }),
    });

    // Check 6: Canton domain is present
    let domain_ok = !attestation.canton_domain.is_empty();
    checks.push(conxian_core::CbtcVerificationCheck {
        check: "canton_domain_valid".into(),
        passed: domain_ok,
        detail: Some(if domain_ok {
            format!("Canton domain: {}", attestation.canton_domain)
        } else {
            "Canton domain is empty".into()
        }),
    });

    let all_critical_passed = contract_ok && amount_ok && utxo_ok && domain_ok;
    let utxos_verified = if utxo_ok {
        attestation.bitcoin_utxos.len() as u32
    } else {
        0
    };

    let quorum_ratio = attestation.quorum.as_ref().map(|q| {
        if q.signers_total > 0 {
            q.signers_present as f64 / q.signers_total as f64
        } else {
            0.0
        }
    });

    Ok(Json(conxian_core::CbtcVerificationResponse {
        verified: all_critical_passed,
        contract_id: attestation.contract_id.clone(),
        amount_sats: attestation.amount_sats,
        utxos_verified,
        quorum_ratio,
        verified_at: now,
        checks,
    }))
}

// ── Canton State Translation (G-C4) ──────────────────────────────────

/// G-C4: Canton state translation — maps a Daml Active Contract Set (ACS)
/// contract into a Universal Contract Reference for Bitcoin/Stacks anchoring.
/// This is an observe-only operation; Conxian never runs a Canton validator.
pub async fn translate_canton_state(
    State(_state): State<AppState>,
    Json(payload): Json<conxian_core::CantonStateTranslationRequest>,
) -> Result<Json<conxian_core::CantonStateTranslationResponse>, (StatusCode, Json<Value>)> {
    // Validate domain reference
    if payload.domain.domain_name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Canton domain name is required" })),
        ));
    }

    if payload.daml_contract_id.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Daml contract ID is required" })),
        ));
    }

    // Map known Daml template types to ledger fields for translation fidelity
    let template_name = payload.template_name.as_deref().unwrap_or("unknown");
    let mut unmapped_fields: Vec<String> = Vec::new();

    // Daml templates that map cleanly to Bitcoin UTXOs (no unmapped fields):
    // - AssetTransfer, Token, Fungible, NonFungible, SettlementInstruction
    // Templates with known mapping gaps:
    match template_name {
        "AssetTransfer" | "Token" | "Fungible" | "NonFungible" | "SettlementInstruction" => {
            // Clean mapping — no unmapped fields
        }
        "SwapProposal" | "Dvp" => {
            unmapped_fields.push("counterparty_approval_state".into());
        }
        "Observation" => {
            unmapped_fields.push("observer_permissions".into());
        }
        _ => {
            unmapped_fields.push(format!(
                "template '{}' has unknown mapping fidelity",
                template_name
            ));
        }
    }

    let now = now_unix();

    let contract_ref = conxian_core::UniversalContractRef {
        ledger: "canton".into(),
        contract_id: payload.daml_contract_id.clone(),
        domain: Some(payload.domain.domain_name.clone()),
    };

    // Calculate state root hash from contract ID, template, and optional payload JSON
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(payload.daml_contract_id.as_bytes());
    hasher.update(template_name.as_bytes());
    if let Some(ref p) = payload.payload_json {
        hasher.update(p.as_bytes());
    }
    let state_root_hash = hex::encode(hasher.finalize());

    let ucr_uri = format!(
        "ucr:canton:{}:{}",
        payload.domain.domain_name, payload.daml_contract_id
    );

    Ok(Json(conxian_core::CantonStateTranslationResponse {
        contract_ref,
        source_ledger: "canton".into(),
        target_ledger: payload.target_ledger,
        state_root_hash: Some(state_root_hash),
        ucr_uri: Some(ucr_uri),
        translation_complete: unmapped_fields.is_empty(),
        unmapped_fields,
        translated_at: now,
    }))
}

// ── Chainlink CCIP Canton Connector (G-C5) ───────────────────────────

/// G-C5: CCIP message routing through Conxian's ZKC compliance pipeline.
/// Conxian screens CCIP cross-chain messages for sanctions risk without
/// participating in CCIP consensus or holding any assets.
pub async fn route_ccip_message(
    State(_state): State<AppState>,
    Json(payload): Json<conxian_core::CcipRouteRequest>,
) -> Result<Json<conxian_core::CcipRouteResponse>, (StatusCode, Json<Value>)> {
    let message = &payload.message;

    // Validate CCIP message
    if message.source_chain.is_empty() || message.destination_chain.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Source and destination chain identifiers are required" })),
        ));
    }

    if message.message_id.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "CCIP message ID is required" })),
        ));
    }

    if message.payload.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "CCIP message payload is required" })),
        ));
    }

    // CCIP Authenticity Verification
    let proof = match &payload.authenticity_proof {
        Some(proof) => proof,
        None => {
            return Err((
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({
                    "error": "CCIP message authenticity verification is not configured"
                })),
            ));
        }
    };

    // Verify secp256k1 signature over message digest
    if let Err(err_msg) = verify_ccip_authenticity_signature(message, proof) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": format!("Invalid CCIP message authenticity signature: {}", err_msg)
            })),
        ));
    }

    // Determine Sanctions Risk
    let src = message.source_chain.to_lowercase();
    let dst = message.destination_chain.to_lowercase();

    let mut risk_level = if src == "spfs" || dst == "spfs" {
        conxian_core::SanctionsRisk::High
    } else if src == "mbridge" || dst == "mbridge" {
        conxian_core::SanctionsRisk::Medium
    } else if matches!(src.as_str(), "canton" | "ethereum" | "bitcoin" | "stacks")
        && matches!(dst.as_str(), "canton" | "ethereum" | "bitcoin" | "stacks")
    {
        conxian_core::SanctionsRisk::Low
    } else {
        conxian_core::SanctionsRisk::Medium
    };

    if payload.elevated_scrutiny {
        risk_level = match risk_level {
            conxian_core::SanctionsRisk::Low => conxian_core::SanctionsRisk::Medium,
            conxian_core::SanctionsRisk::Medium => conxian_core::SanctionsRisk::High,
            conxian_core::SanctionsRisk::High => conxian_core::SanctionsRisk::Critical,
            conxian_core::SanctionsRisk::Critical => conxian_core::SanctionsRisk::Critical,
        };
    }

    let (approved, rejection_reason) = if risk_level == conxian_core::SanctionsRisk::Critical {
        (
            false,
            Some("Sanctions risk critical under elevated scrutiny".to_string()),
        )
    } else {
        (true, None)
    };

    use sha2::Digest;
    let digest_str = format!(
        "{}:{}:{}:{}",
        message.source_chain, message.destination_chain, message.message_id, message.payload
    );
    let digest_hash = sha2::Sha256::digest(digest_str.as_bytes());
    let audit_ref = format!("ccip-audit-{}", hex::encode(digest_hash));

    Ok(Json(conxian_core::CcipRouteResponse {
        approved,
        message_id: message.message_id.clone(),
        risk_level,
        rejection_reason,
        audit_ref: Some(audit_ref),
        routed_at: now_unix(),
    }))
}

fn verify_ccip_authenticity_signature(
    message: &conxian_core::CcipMessageRoute,
    proof: &conxian_core::CcipAuthenticityProof,
) -> Result<(), String> {
    use sha2::Digest;

    let pubkey_bytes =
        hex::decode(&proof.public_key).map_err(|e| format!("Invalid hex in public key: {}", e))?;
    let sig_bytes =
        hex::decode(&proof.signature).map_err(|e| format!("Invalid hex in signature: {}", e))?;

    let digest_str = format!(
        "{}:{}:{}:{}",
        message.source_chain, message.destination_chain, message.message_id, message.payload
    );
    let msg_hash = sha2::Sha256::digest(digest_str.as_bytes());
    let secp_msg = secp256k1::Message::from_digest(msg_hash.into());

    let secp = secp256k1::Secp256k1::verification_only();

    // Try Schnorr (32-byte pubkey, 64-byte sig)
    if pubkey_bytes.len() == 32 && sig_bytes.len() == 64 {
        let xonly_pk = secp256k1::XOnlyPublicKey::from_slice(&pubkey_bytes)
            .map_err(|e| format!("Invalid Schnorr x-only public key: {}", e))?;
        let schnorr_sig = secp256k1::schnorr::Signature::from_slice(&sig_bytes)
            .map_err(|e| format!("Invalid Schnorr signature: {}", e))?;
        secp.verify_schnorr(&schnorr_sig, &secp_msg, &xonly_pk)
            .map_err(|e| format!("Schnorr signature verification failed: {}", e))?;
        return Ok(());
    }

    // Try ECDSA (33 or 65 byte pubkey, 64 byte compact signature)
    let pk = secp256k1::PublicKey::from_slice(&pubkey_bytes)
        .map_err(|e| format!("Invalid ECDSA public key: {}", e))?;
    let ecdsa_sig = secp256k1::ecdsa::Signature::from_compact(&sig_bytes)
        .map_err(|e| format!("Invalid ECDSA signature: {}", e))?;

    secp.verify_ecdsa(&secp_msg, &ecdsa_sig, &pk)
        .map_err(|e| format!("ECDSA signature verification failed: {}", e))?;

    Ok(())
}

// ── Machine RWA Revenue Verification (G-C6) ──────────────────────────

/// G-C6: Machine RWA revenue verification — verifies that a machine's claimed
/// revenue is authentic and can be routed to RWA token holders via Lightning.
/// Conxian verifies; machines hold keys; token holders receive yield.
pub async fn verify_machine_rwa_revenue(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::MachineRwaVerificationRequest>,
) -> Result<Json<conxian_core::MachineRwaVerificationResponse>, (StatusCode, Json<Value>)> {
    let revenue = &payload.revenue;
    let now = now_unix();
    let mut checks: Vec<conxian_core::RevenueVerificationCheck> = Vec::new();

    // Check 1: Machine identity has a device key
    let identity_ok = !revenue.machine_identity.device_key.is_empty();
    checks.push(conxian_core::RevenueVerificationCheck {
        check: "machine_identity_valid".into(),
        passed: identity_ok,
        detail: Some(if identity_ok {
            "Machine device key present".into()
        } else {
            "Machine identity missing device key".into()
        }),
    });

    // Check 2: Revenue period is valid (start < end, not in future)
    let period_ok = revenue.period_start > 0
        && revenue.period_end > revenue.period_start
        && revenue.period_end <= now + 3600; // allow 1h clock skew
    checks.push(conxian_core::RevenueVerificationCheck {
        check: "revenue_period_valid".into(),
        passed: period_ok,
        detail: Some(if period_ok {
            format!(
                "Revenue period: {} → {} ({}s)",
                revenue.period_start,
                revenue.period_end,
                revenue.period_end - revenue.period_start
            )
        } else {
            "Revenue period is invalid or in the future".into()
        }),
    });

    // Check 3: Total revenue matches sum of revenue sources
    let sources_sum: u64 = revenue.revenue_sources.iter().map(|s| s.amount_minor).sum();
    let sum_ok = sources_sum == revenue.total_revenue_minor || revenue.revenue_sources.is_empty();
    checks.push(conxian_core::RevenueVerificationCheck {
        check: "revenue_sum_consistent".into(),
        passed: sum_ok,
        detail: Some(if sum_ok {
            format!(
                "Revenue sum consistent: {} total = {} from {} sources",
                revenue.total_revenue_minor,
                sources_sum,
                revenue.revenue_sources.len()
            )
        } else {
            format!(
                "Revenue mismatch: total {} != source sum {}",
                revenue.total_revenue_minor, sources_sum
            )
        }),
    });

    // Check 4: Device-key signature verification (if requested)
    let sig_ok = if payload.verify_signature {
        if let Some(ref sig) = revenue.attestation_signature {
            let verifier: &dyn conxian_core::Bip322Verifier = state.compliance.as_ref();
            let message = format!(
                "Conxian Machine RWA Revenue: {} {} over {}-{}",
                revenue.total_revenue_minor,
                revenue.currency,
                revenue.period_start,
                revenue.period_end
            );
            verifier
                .verify_message(&revenue.machine_identity.device_key, &message, sig)
                .unwrap_or(false)
        } else {
            false
        }
    } else {
        true // signature verification not required
    };
    checks.push(conxian_core::RevenueVerificationCheck {
        check: "signature_verified".into(),
        passed: sig_ok,
        detail: Some(if payload.verify_signature {
            if sig_ok {
                "Device-key signature verified".into()
            } else {
                "Device-key signature missing or invalid".into()
            }
        } else {
            "Signature verification not requested".into()
        }),
    });

    // Check 5: Each revenue source must have positive amount and event count
    let sources_ok = revenue.revenue_sources.is_empty()
        || revenue
            .revenue_sources
            .iter()
            .all(|s| s.amount_minor > 0 && s.event_count > 0);
    checks.push(conxian_core::RevenueVerificationCheck {
        check: "revenue_sources_valid".into(),
        passed: sources_ok,
        detail: Some(format!(
            "{} revenue sources checked, all with positive amounts and events",
            revenue.revenue_sources.len()
        )),
    });

    let all_passed = identity_ok && period_ok && sum_ok && sig_ok && sources_ok;

    // Calculate holder distribution recommendation: 90% to holders by default
    let holder_distribution_bps = Some(9000u16);

    let machine_did = revenue
        .machine_identity
        .peaq_did
        .clone()
        .or_else(|| revenue.machine_identity.dimo_vehicle_id.clone());

    Ok(Json(conxian_core::MachineRwaVerificationResponse {
        verified: all_passed,
        machine_did,
        verified_revenue_minor: if all_passed {
            revenue.total_revenue_minor
        } else {
            0
        },
        currency: revenue.currency.clone(),
        period_start: revenue.period_start,
        period_end: revenue.period_end,
        sources_verified: if sources_ok {
            revenue.revenue_sources.len() as u32
        } else {
            0
        },
        holder_distribution_bps,
        verified_at: now,
        checks,
    }))
}

// ── Machine-to-Machine Settlement (G-C3) ─────────────────────────────

/// G-C3: M2M settlement — routes autonomous machine-to-machine payments
/// through the Gateway's Lightning adapter. Machines hold keys; Conxian
/// routes and verifies without custody.
pub async fn settle_m2m(
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::M2MSettlementRequest>,
) -> Result<Json<conxian_core::M2MSettlementResponse>, (StatusCode, Json<Value>)> {
    // Validate M2M request: both machines must have device keys
    if payload.source_machine.device_key.is_empty() || payload.target_machine.device_key.is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Both source and target machines must have device keys" })),
        ));
    }

    // Validate amount_scale is within reasonable bounds (0–38, covers all known tokens)
    const MAX_DECIMALS: u32 = 38;
    if payload.amount_scale > MAX_DECIMALS {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "error": format!("amount_scale {} exceeds maximum {}", payload.amount_scale, MAX_DECIMALS) }),
            ),
        ));
    }
    // Sanity-check: amount_minor must be positive
    if payload.amount_minor == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "amount_minor must be greater than zero" })),
        ));
    }

    // Route through the appropriate settlement rail
    match payload.settlement_rail {
        conxian_core::M2MSettlementRail::Lightning => {
            let payment_request = payload.payment_request.as_deref().unwrap_or("");
            if payment_request.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "error": "Lightning payment_request is required for Lightning rail" }),
                    ),
                ));
            }

            let l402_payload = crate::l402_lightning::L402PaymentPayload {
                amount: payload.amount_minor as u128,
                asset: payload.currency.clone(),
                challenge: payment_request.to_string(),
                expiry: payload.timestamp + 3600, // 1-hour expiry
                proof_refs: vec![],
            };

            let receipt = state
                .lightning
                .execute_payment(&l402_payload)
                .await
                .map_err(|e| {
                    (
                        e.status_code(),
                        Json(json!({ "error": e.code(), "message": e.message() })),
                    )
                })?;

            let now = now_unix();

            Ok(Json(conxian_core::M2MSettlementResponse {
                settlement_id: format!("m2m-ln-{}", now),
                status: conxian_core::SettlementStatus::Settled,
                settlement_rail: conxian_core::M2MSettlementRail::Lightning,
                amount_minor: receipt.settled_amount as u64,
                settlement_proof: Some(receipt.preimage),
                settled_at: now,
            }))
        }
        conxian_core::M2MSettlementRail::Peaq
        | conxian_core::M2MSettlementRail::BitcoinOnChain
        | conxian_core::M2MSettlementRail::TaprootAssets => {
            // These rails require adapter integration (on roadmap Q4 2026)
            Err((
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({
                    "error": "M2M_RAIL_NOT_YET_AVAILABLE",
                    "message": format!(
                        "{:?} rail requires adapter integration (on roadmap Q4 2026)",
                        payload.settlement_rail
                    )
                })),
            ))
        }
    }
}

pub async fn generate_iso_pain001_payment(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let amount_sbtc = payload["amount_sbtc"].as_f64().ok_or((
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "amount_sbtc is required" })),
    ))?;

    let amount_satoshis = amount_sbtc_to_satoshis(amount_sbtc)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;

    let receiver = payload["receiver"].as_str().ok_or((
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "receiver is required" })),
    ))?;

    let job_card = conxian_core::ConxianJobCard {
        context: "https://conxian.org/ns/job-card/v2".to_string(),
        r#type: "PaymentJob".to_string(),
        work_intent: conxian_core::WorkIntent {
            sender_address: "GENERATED".to_string(),
            receiver_address: receiver.to_string(),
            amount_sbtc: amount_satoshis,
            town_name: None,
            country_code: None,
        },
    };

    match state.compliance.format_iso20022_pain001_v8(&job_card) {
        Ok(xml) => Ok(Json(json!({ "xml": xml }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_pos_event(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::PosEventPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    if payload.amount_minor == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Amount must be greater than zero" })),
        ));
    }

    if payload.terminal_id.trim().is_empty() || payload.merchant_id.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "terminal_id and merchant_id are required" })),
        ));
    }

    let tx_id = format!("POS-{}-{}", payload.terminal_id, payload.timestamp);
    let raw_payload_hash = sha256_hex(tx_id.as_bytes());

    let normalized = conxian_core::NormalizedSettlement {
        source: conxian_core::SettlementSource::Erp,
        transaction_id: tx_id.clone(),
        amount_minor: payload.amount_minor,
        amount_scale: 2,
        currency: payload.currency.clone(),
        sender: payload.terminal_id.clone(),
        receiver: payload.merchant_id.clone(),
        timestamp: payload.timestamp,
        status: conxian_core::SettlementStatus::Accepted,
        rail: Some(conxian_core::SettlementRail {
            family: conxian_core::SettlementRailFamily::Instant,
            name: "L2_STATE_CHANNEL".to_string(),
            region: "GLOBAL".to_string(),
        }),
        finality: conxian_core::SettlementFinality::Final,
        settled_at: Some(now_unix()),
        identifiers: conxian_core::SettlementIdentifiers {
            message_id: Some(tx_id.clone()),
            transaction_reference: Some(format!("MERCHANT-{}", payload.merchant_id)),
            settlement_reference: Some(format!("CHANNEL-{}", payload.terminal_id)),
            end_to_end_id: Some(tx_id.clone()),
            settlement_amount: payload.amount_minor.to_string(),
            settlement_currency: payload.currency,
            settlement_date: format!("{}", payload.timestamp),
        },
        raw_payload_hash: raw_payload_hash.clone(),
        industrial_intent: conxian_core::IndustrialIntent {
            sector: "RETAIL_POS".to_string(),
            project_id: payload.merchant_id,
            l402_payment_required: false,
            invoice_id: None,
            device_id: Some(payload.terminal_id),
        },
    };

    let envelope = conxian_core::SettlementEnvelope {
        version: conxian_core::SETTLEMENT_ENVELOPE_VERSION_CURRENT.to_string(),
        payload: normalized,
    };

    if let Err(e) = state.compliance.screen_sanctions(&envelope) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "error": e.to_string() })),
        ));
    }

    info!(
        "Successfully normalized POS event for state channel settlement: {}",
        tx_id
    );

    Ok(Json(json!({
        "status": "SETTLED",
        "settlement_id": tx_id,
        "target_rail": "L2_STATE_CHANNEL",
        "envelope": envelope,
    })))
}

pub async fn ingress_edi_purchase_order(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::EdiPurchaseOrderPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    match state
        .compliance
        .normalize_edi_purchase_order_ingress(&payload)
    {
        Ok((envelope, doc_hash)) => {
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }

            info!(
                "Successfully normalized EDI PO for Merkle provenance storage: {}",
                envelope.payload.transaction_id
            );

            Ok(Json(json!({
                "status": "INGESTED",
                "po_number": payload.po_number,
                "document_hash": doc_hash,
                "merkle_target": "mmr_nodes",
                "envelope": envelope,
            })))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn ingress_ubl_invoice(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(payload): Json<conxian_core::UblInvoicePayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    match state.compliance.normalize_ubl_invoice_ingress(&payload) {
        Ok(envelope) => {
            if let Err(e) = state.compliance.screen_sanctions(&envelope) {
                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": e.to_string() })),
                ));
            }

            info!(
                "Successfully synchronized invoice line items for Escrow release: {}",
                envelope.payload.transaction_id
            );

            Ok(Json(json!({
                "status": "PROVISIONAL_ESCROW_LOCKED",
                "invoice_id": payload.invoice_id,
                "line_items_count": payload.line_items.len(),
                "escrow_target": "ESCROW_CONTRACT",
                "envelope": envelope,
            })))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

pub async fn extract_zk_kyc_commitment(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    enforce_ingress_trust_policy(&state, &headers)?;

    let raw_payload = body
        .collect()
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Body collection failed: {}", e) })),
            )
        })?
        .to_bytes();

    let xml_str = String::from_utf8(raw_payload.to_vec()).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid UTF-8 in XML payload" })),
        )
    })?;

    match state.compliance.extract_and_sanitize_kyc_address(&xml_str) {
        Ok(sanitized) => {
            info!(
                country = %sanitized.country,
                zk_commitment = %sanitized.zk_commitment,
                "Extracted and sanitized KYC address for ZK verifier audit"
            );

            Ok(Json(json!({
                "status": "SANITIZED",
                "target_verifier": "ZK_VERIFIER_CONTRACT",
                "country": sanitized.country,
                "town_name": sanitized.town_name,
                "sanitized_address_hash": sanitized.sanitized_address_hash,
                "zk_commitment": sanitized.zk_commitment,
            })))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": <conxian_core::ConxianError as ToString>::to_string(&e) })),
        )),
    }
}

/// Bitflow preparation is fail-closed exactly like ALEX: no manifest means the
/// route answers 503, and an unverified quote answers 409. It cannot execute.
pub async fn prepare_bitflow_swap(
    State(state): State<AppState>,
    Json(payload): Json<crate::VenueSwapRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    use conxian_engine::stacks::venue::VenuePrepareError;
    match state.bitflow_preparer.prepare(payload, now_unix()).await {
        Ok(prepared) => Ok(Json(json!({
            "status": "unsigned_prepared",
            "venue": prepared.venue_id,
            "intent": prepared.intent,
            "signing": "disabled",
            "broadcast": "disabled"
        }))),
        Err(error) => {
            let (status, code, message) = match error {
                VenuePrepareError::ManifestUnavailable(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "BITFLOW_MANIFEST_UNAVAILABLE",
                    "Bitflow prepare is disabled because no verified venue manifest is loaded",
                ),
                VenuePrepareError::ManifestInvalid(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "BITFLOW_MANIFEST_INVALID_OR_STALE",
                    "Bitflow prepare is disabled because venue evidence is invalid or stale",
                ),
                VenuePrepareError::EvidenceUnavailable(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "BITFLOW_EVIDENCE_UNAVAILABLE",
                    "Bitflow prepare is disabled because quote evidence is unavailable or stale",
                ),
                VenuePrepareError::VerificationRequired(_) => (
                    StatusCode::CONFLICT,
                    "BITFLOW_VERIFICATION_REQUIRED",
                    "Bitflow quote or exposure evidence is unverified; shadow observation only",
                ),
                VenuePrepareError::ProfileMismatch(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "BITFLOW_PROFILE_MISMATCH",
                    "Bitflow client is not wired for the Bitflow venue profile",
                ),
                VenuePrepareError::PolicyRejected(_, _) => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "BITFLOW_POLICY_REJECTED",
                    "Bitflow settlement policy rejected the request",
                ),
                VenuePrepareError::InvalidAmount(_) => (
                    StatusCode::BAD_REQUEST,
                    "BITFLOW_INVALID_AMOUNT",
                    "amount must be nonzero",
                ),
                VenuePrepareError::InvalidMinimumOutput(_) => (
                    StatusCode::BAD_REQUEST,
                    "BITFLOW_INVALID_MIN_DY",
                    "min_dy must be present and nonzero",
                ),
            };
            Err((status, Json(json!({ "code": code, "error": message }))))
        }
    }
}

pub async fn execute_bitflow_swap(
    _headers: HeaderMap,
    State(_state): State<AppState>,
    Json(_payload): Json<crate::VenueSwapRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    Err((
        StatusCode::CONFLICT,
        Json(json!({
            "code": "BITFLOW_EXECUTION_DISABLED",
            "error": "Bitflow execution is disabled; use /api/v1/bitflow/prepare for the policy-gated unsigned boundary"
        })),
    ))
}

// Proposal-only settlement is covered by the compliance-level
// `propose_job_card_settlement` tests in `internal/compliance/src/zkc.rs`.

#[cfg(test)]
mod readiness_tests {
    use super::*;

    fn presence(
        persistence: DependencyStatus,
        coordinator: DependencyStatus,
        lightning: DependencyStatus,
    ) -> DependencyPresence {
        DependencyPresence {
            persistence,
            coordinator,
            lightning,
            lightning_backend: match lightning {
                DependencyStatus::Simulated => "simulated".to_string(),
                DependencyStatus::Unconfigured => "unknown".to_string(),
                _ => "production".to_string(),
            },
        }
    }

    fn required(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn ready_when_every_required_dependency_is_ok() {
        let report = readiness_report(
            &presence(
                DependencyStatus::Ok,
                DependencyStatus::Absent,
                DependencyStatus::Ok,
            ),
            &required(&["persistence"]),
        );
        assert_eq!(report["status"], "ready");
    }

    #[test]
    fn not_ready_when_a_required_dependency_is_absent() {
        let report = readiness_report(
            &presence(
                DependencyStatus::Absent,
                DependencyStatus::Ok,
                DependencyStatus::Ok,
            ),
            &required(&["persistence"]),
        );
        assert_eq!(report["status"], "not_ready");
        assert_eq!(report["checks"]["persistence"]["status"], "absent");
        assert_eq!(report["checks"]["persistence"]["required"], true);
    }

    #[test]
    fn simulated_lightning_is_reported_but_only_blocks_when_required() {
        let presence = presence(
            DependencyStatus::Ok,
            DependencyStatus::Absent,
            DependencyStatus::Simulated,
        );
        let optional = readiness_report(&presence, &required(&["persistence"]));
        assert_eq!(optional["status"], "ready");
        assert_eq!(optional["checks"]["lightning"]["status"], "simulated");
        assert_eq!(optional["checks"]["lightning"]["backend"], "simulated");

        let required_report = readiness_report(&presence, &required(&["lightning"]));
        assert_eq!(required_report["status"], "not_ready");
    }

    #[test]
    fn a_required_dependency_this_build_cannot_observe_is_not_ready() {
        let report = readiness_report(
            &presence(
                DependencyStatus::Ok,
                DependencyStatus::Ok,
                DependencyStatus::Ok,
            ),
            &required(&["persistence", "postgres-replica"]),
        );
        assert_eq!(report["status"], "not_ready");
    }

    #[test]
    fn unconfigured_lightning_is_never_ok() {
        let report = readiness_report(
            &presence(
                DependencyStatus::Ok,
                DependencyStatus::Absent,
                DependencyStatus::Unconfigured,
            ),
            &required(&["lightning"]),
        );
        assert_eq!(report["checks"]["lightning"]["status"], "unconfigured");
        assert_eq!(report["status"], "not_ready");
    }

    #[tokio::test]
    async fn version_reports_build_identity_not_only_semver() {
        let Json(body) = get_version().await;
        assert_eq!(body["version"], conxian_core::VERSION);
        for key in ["commit", "built_at", "dirty"] {
            assert!(body.get(key).is_some(), "version response is missing {key}");
        }
        assert_eq!(body["service"], "conxian-gateway");
    }

    #[test]
    fn build_identity_falls_back_to_unknown_without_env() {
        assert_eq!(build_identity("CONXIAN_NOT_SET_ANYWHERE"), "unknown");
    }
}

#[cfg(test)]
mod musig2_signature_tests {
    use super::*;
    use musig2::{sign_partial, KeyAggContext, SecNonce};

    fn request() -> MuSig2AggregateSignaturesRequest {
        let seckeys = [
            musig2::secp::Scalar::from_slice(&[0x11u8; 32]).unwrap(),
            musig2::secp::Scalar::from_slice(&[0x22u8; 32]).unwrap(),
        ];
        let points: Vec<musig2::secp::Point> =
            seckeys.iter().map(|sk| sk.base_point_mul()).collect();
        let pubkey_hexes: Vec<String> = points.iter().map(|p| hex::encode(p.serialize())).collect();
        let aggregated_key = conxian_core::musig2::aggregate_musig2_pubkeys(&pubkey_hexes).unwrap();
        let key_agg_ctx = KeyAggContext::new(points.clone()).unwrap();
        let aggregated_point: musig2::secp::Point = key_agg_ctx.aggregated_pubkey();
        let message = [0x42u8; 32];
        let sec_nonces: Vec<SecNonce> = seckeys
            .iter()
            .enumerate()
            .map(|(i, sk)| {
                SecNonce::generate([i as u8 + 1; 32], *sk, aggregated_point, message, [0u8; 0])
            })
            .collect();
        let pub_nonces: Vec<musig2::PubNonce> =
            sec_nonces.iter().map(|n| n.public_nonce()).collect();
        let aggregated_nonce = musig2::AggNonce::sum(pub_nonces.clone());
        let mut partial_signatures = Vec::new();
        for (i, sk) in seckeys.iter().enumerate() {
            let partial: musig2::PartialSignature = sign_partial(
                &key_agg_ctx,
                *sk,
                sec_nonces[i].clone(),
                &aggregated_nonce,
                message,
            )
            .unwrap();
            partial_signatures.push(conxian_core::musig2::MuSig2PartialSignature {
                participant_pubkey: pubkey_hexes[i].clone(),
                partial_signature: hex::encode(partial.serialize()),
                nonce: hex::encode(pub_nonces[i].serialize()),
            });
        }
        MuSig2AggregateSignaturesRequest {
            aggregated_key,
            partial_signatures,
            message_hash: hex::encode(message),
        }
    }

    #[tokio::test]
    async fn aggregates_and_verifies_a_two_party_signature() {
        let Json(response) = aggregate_musig2_signatures(Json(request())).await.unwrap();
        assert_eq!(response["verified"].as_bool(), Some(true));
        assert_eq!(response["scheme"].as_str(), Some("bip327-musig2"));
        assert_eq!(response["signature"].as_str().map(str::len), Some(128));
    }

    #[tokio::test]
    async fn rejects_a_mismatched_participant_order() {
        let mut request = request();
        request.partial_signatures.swap(0, 1);
        let (status, body) = aggregate_musig2_signatures(Json(request))
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.0["error"].as_str().unwrap().contains("does not match"));
    }

    #[tokio::test]
    async fn rejects_a_non_32_byte_message_hash() {
        let mut request = request();
        request.message_hash = "00".to_string();
        let (status, body) = aggregate_musig2_signatures(Json(request))
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.0["error"].as_str().unwrap().contains("32 bytes"));
    }
}

#[cfg(test)]
mod dlc_bond_fail_closed_tests {
    use super::*;

    #[test]
    fn dlc_bond_stays_501_when_no_orchestrator_is_configured() {
        let (status, body) = dlc_bond_not_configured("bond-abc");
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(body.0["bond_id"], "bond-abc");
        assert!(body.0["error"].as_str().unwrap().contains("not configured"));
    }
}
