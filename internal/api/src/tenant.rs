//! Multi-tenant API-key authentication, Fusion JWT verification, and the
//! combined managed-auth middleware for the Managed SaaS Gateway surface.
//!
//! The managed surface (`https://api.conxian-labs.com/v1/agent`) accepts one of:
//!   * a managed API key (`cxn_agent_…`) minted by the Merchant-of-Record
//!     billing webhook and stored in Neon Postgres (mirrored to env for the
//!     gateway process), or
//!   * a short-lived Fusion JWT (HS256) issued by the same billing flow.
//!
//! Both resolve to a `TenantContext` (tenant id + tier) which feeds per-tenant
//! rate limiting and Sentinel secret filtering. The legacy institutional
//! `API_TOKEN` remains accepted for administrative routes only.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::Response,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tracing::{info, warn};

use crate::audit::{AuditEvent, AuditSink, FileAuditSink, InMemoryAuditSink};
use crate::mor_webhook::{hash_key, KeyStore};
use crate::rate_limit::RateLimiter;
use crate::sentinel::Sentinel;

type HmacSha256 = Hmac<Sha256>;

const DEFAULT_RATE_LIMIT_PER_MINUTE: u32 = 120;
const DEFAULT_AUDIT_CAPACITY: usize = 256;
const MAX_FUSION_JWT_REMAINING_TTL_SECONDS: u64 = 900;
const MAX_TENANT_ID_BYTES: usize = 128;

/// The tiers a Fusion token may carry. Managed/internal tiers are issued by the
/// registry; subscription tiers are issued by the billing activation path
/// (`validate_activation` signs with the plan tier), so the verifier must accept
/// them or activation fails closed for every paid plan.
fn is_accepted_fusion_tier(tier: &str) -> bool {
    matches!(
        tier,
        "managed" | "enterprise" | "strict" | "starter" | "indie" | "business" | "pro"
    )
}

#[cfg(test)]
const FUSION_JWT_TTL_SECONDS: u64 = 300;

/// A resolved tenant identity for an authenticated managed subscriber.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantContext {
    pub tenant_id: String,
    pub tier: String,
}

/// Minimal HS256 JWT verifier for Fusion-issued short-lived tokens.
#[derive(Clone)]
pub struct FusionJwt {
    secret: Option<String>,
}

#[derive(Debug)]
pub enum JwtError {
    Malformed,
    BadSignature,
    Expired,
    MissingClaims,
}

#[derive(Deserialize)]
struct FusionClaims {
    sub: Option<String>,
    tier: Option<String>,
    exp: Option<u64>,
}

#[derive(Deserialize)]
struct FusionHeader {
    alg: String,
    typ: String,
}

impl FusionJwt {
    pub fn new(secret: Option<String>) -> Self {
        Self { secret }
    }

    /// Verify an HS256 JWT and return its tenant context.
    pub fn verify(&self, token: &str) -> Result<TenantContext, JwtError> {
        let secret = self.secret.as_deref().ok_or(JwtError::BadSignature)?;
        if secret.is_empty() {
            return Err(JwtError::BadSignature);
        }

        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(JwtError::Malformed);
        }

        let header = URL_SAFE_NO_PAD
            .decode(parts[0])
            .map_err(|_| JwtError::Malformed)?;
        let header: FusionHeader =
            serde_json::from_slice(&header).map_err(|_| JwtError::Malformed)?;
        if header.alg != "HS256" || header.typ != "JWT" {
            return Err(JwtError::Malformed);
        }

        let signing_input = format!("{}.{}", parts[0], parts[1]);

        let mut mac =
            HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| JwtError::BadSignature)?;
        mac.update(signing_input.as_bytes());
        let expected = mac.finalize().into_bytes();

        let provided = URL_SAFE_NO_PAD
            .decode(parts[2])
            .map_err(|_| JwtError::BadSignature)?;

        if expected.len() != provided.len() || expected.as_slice().ct_eq(&provided).unwrap_u8() != 1
        {
            return Err(JwtError::BadSignature);
        }

        let payload = URL_SAFE_NO_PAD
            .decode(parts[1])
            .map_err(|_| JwtError::Malformed)?;
        let claims: FusionClaims =
            serde_json::from_slice(&payload).map_err(|_| JwtError::Malformed)?;

        let tenant_id = claims.sub.ok_or(JwtError::MissingClaims)?;
        if tenant_id.is_empty()
            || tenant_id.len() > MAX_TENANT_ID_BYTES
            || tenant_id.chars().any(char::is_control)
        {
            return Err(JwtError::MissingClaims);
        }
        let tier = claims.tier.unwrap_or_else(|| "managed".to_string());
        if !is_accepted_fusion_tier(&tier) {
            return Err(JwtError::MissingClaims);
        }

        let exp = claims.exp.ok_or(JwtError::MissingClaims)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if exp <= now || exp.saturating_sub(now) > MAX_FUSION_JWT_REMAINING_TTL_SECONDS {
            return Err(JwtError::Expired);
        }

        Ok(TenantContext { tenant_id, tier })
    }

    /// Issue a short-lived HS256 token (billing activation path).
    pub(crate) fn issue(&self, tenant_id: &str, tier: &str, ttl_seconds: u64) -> String {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD as E;
        let header = E.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let claims = serde_json::json!({
            "sub": tenant_id,
            "tier": tier,
            "exp": now.saturating_add(ttl_seconds.min(MAX_FUSION_JWT_REMAINING_TTL_SECONDS)),
        });
        let payload = E.encode(claims.to_string().as_bytes());
        let signing_input = format!("{}.{}", header, payload);
        let secret = self.secret.as_deref().unwrap_or_default();
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(signing_input.as_bytes());
        let sig = E.encode(mac.finalize().into_bytes());
        format!("{}.{}.{}", header, payload, sig)
    }
}

/// Registry of managed API keys (key -> tenant context) plus the legacy token.
#[derive(Clone)]
pub struct TenantKeyRegistry {
    keys: Arc<HashMap<String, TenantContext>>,
    legacy_token: Option<String>,
}

impl TenantKeyRegistry {
    pub fn from_env(legacy_token: &str) -> Self {
        let mut keys = HashMap::new();
        if let Ok(raw) = std::env::var("MANAGED_API_KEYS") {
            // Expected shape: {"<api_key>": "<tenant_id>"}
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                for (api_key, tenant_id) in map {
                    if !api_key.is_empty() && !tenant_id.is_empty() {
                        keys.insert(
                            api_key,
                            TenantContext {
                                tenant_id,
                                tier: "managed".to_string(),
                            },
                        );
                    }
                }
            }
        }

        let legacy_token = if legacy_token.is_empty() {
            None
        } else {
            Some(legacy_token.to_string())
        };

        Self {
            keys: Arc::new(keys),
            legacy_token,
        }
    }

    /// Resolve a bearer token to a tenant context, checking managed keys first
    /// then the legacy institutional token.
    pub fn authenticate(&self, bearer: &str) -> Option<TenantContext> {
        if let Some(ctx) = self.keys.get(bearer) {
            return Some(ctx.clone());
        }
        if let Some(legacy) = self.legacy_token.as_deref() {
            if !legacy.is_empty() && bearer.as_bytes().ct_eq(legacy.as_bytes()).unwrap_u8() == 1 {
                return Some(TenantContext {
                    tenant_id: "institutional".to_string(),
                    tier: "strict".to_string(),
                });
            }
        }
        None
    }

    /// All live secret values held by this registry (for Sentinel redaction).
    pub fn secret_values(&self) -> Vec<String> {
        let mut out: Vec<String> = self.keys.keys().cloned().collect();
        if let Some(legacy) = self.legacy_token.clone() {
            out.push(legacy);
        }
        out
    }
}

/// Combined managed-auth state: registry + fusion JWT + rate limiter + sentinel.
#[derive(Clone)]
pub struct ManagedAuth {
    registry: TenantKeyRegistry,
    fusion: FusionJwt,
    limiter: RateLimiter,
    sentinel: Sentinel,
    /// Durable key store (Neon/Postgres) for keys minted by the MoR webhook.
    /// When present, a `cxn_agent_*` bearer is resolved by SHA-256 hash against
    /// the store, so a freshly minted key authenticates without any env reload.
    store: Option<Arc<dyn KeyStore>>,
    /// Append-only audit sink for security-relevant denials (redacted).
    audit: Arc<dyn AuditSink>,
}

impl ManagedAuth {
    pub fn from_env(legacy_token: &str) -> Self {
        Self::from_env_with_store(legacy_token, None)
    }

    pub fn from_env_with_store(legacy_token: &str, store: Option<Arc<dyn KeyStore>>) -> Self {
        let registry = TenantKeyRegistry::from_env(legacy_token);
        let fusion_secret = std::env::var("FUSION_JWT_SECRET")
            .ok()
            .filter(|s| !s.is_empty());
        let fusion = FusionJwt::new(fusion_secret);

        let limit = std::env::var("RATE_LIMIT_REQUESTS_PER_MINUTE")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(DEFAULT_RATE_LIMIT_PER_MINUTE);
        let limiter = RateLimiter::from_env(limit);

        let sentinel = Sentinel::new(registry.secret_values());

        // Shared Postgres sink when selected at startup; otherwise a durable
        // file when configured, else a bounded in-memory ring. A file-open
        // failure falls back to in-memory rather than failing startup.
        let audit: Arc<dyn AuditSink> = if crate::audit::shared_backend_requested() {
            match crate::audit::global_audit_sink() {
                Some(sink) => sink,
                None => {
                    warn!(
                        "AUDIT_BACKEND requests a shared audit sink but none was \
                         initialised; using in-memory (degraded)"
                    );
                    Arc::new(InMemoryAuditSink::new(DEFAULT_AUDIT_CAPACITY))
                }
            }
        } else {
            match std::env::var("AUDIT_LOG_PATH")
                .ok()
                .filter(|path| !path.trim().is_empty())
            {
                Some(path) => match FileAuditSink::open(&path) {
                    Ok(sink) => Arc::new(sink),
                    Err(err) => {
                        warn!(
                            error = %err,
                            path = %path,
                            "Audit file sink unavailable; using in-memory sink"
                        );
                        Arc::new(InMemoryAuditSink::new(DEFAULT_AUDIT_CAPACITY))
                    }
                },
                None => Arc::new(InMemoryAuditSink::new(DEFAULT_AUDIT_CAPACITY)),
            }
        };

        Self {
            registry,
            fusion,
            limiter,
            sentinel,
            store,
            audit,
        }
    }

    /// Authenticate a request bearer, preferring a Fusion JWT then falling back
    /// to a managed API key or the legacy institutional token.
    async fn authenticate_bearer(&self, bearer: &str) -> Option<TenantContext> {
        if let Ok(ctx) = self.fusion.verify(bearer) {
            return Some(ctx);
        }
        if let Some(ctx) = self.registry.authenticate(bearer) {
            return Some(ctx);
        }
        // Durable store fallback: keys minted by the MoR webhook live only as
        // SHA-256 hashes in Neon, so resolve the presented key by hash. This is
        // what makes a fresh mint usable without an env reload. A store error
        // denies the request (fail closed).
        let store = self.store.as_ref()?;
        if !bearer.starts_with("cxn_agent_") {
            return None;
        }
        match store.active_key_by_hash(&hash_key(bearer)).await {
            Ok(Some(key)) => Some(TenantContext {
                tenant_id: key.tenant_id,
                tier: key.tier,
            }),
            Ok(None) => None,
            Err(err) => {
                warn!(error = %err, "Durable key lookup failed; denying managed request");
                None
            }
        }
    }

    /// Authenticate a bearer and apply the per-tenant rate limit, recording any
    /// denial to the audit sink (redacted). Returns the HTTP status the
    /// middleware should surface when the request is rejected.
    async fn authorize(
        &self,
        bearer: Option<&str>,
        path: &str,
    ) -> Result<TenantContext, StatusCode> {
        let tenant = match bearer {
            Some(bearer) => self.authenticate_bearer(bearer).await,
            None => None,
        };
        let Some(tenant) = tenant else {
            let path = self.sentinel.redact(path);
            warn!(path = %path, "Managed request rejected: invalid or missing API key/JWT");
            self.audit
                .record(AuditEvent::new("managed_auth_denied", "anonymous", path));
            return Err(StatusCode::UNAUTHORIZED);
        };
        if !self.limiter.check(&tenant.tenant_id).await {
            let tenant_id = self.sentinel.redact(&tenant.tenant_id);
            warn!(tenant = %tenant_id, "Managed request rate-limited");
            self.audit.record(AuditEvent::new(
                "managed_rate_limited",
                tenant_id,
                "over budget",
            ));
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Ok(tenant)
    }
}

/// Axum middleware enforcing managed-subscriber authentication + rate limiting.
pub async fn managed_auth_middleware(
    State(auth): State<ManagedAuth>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    // Extract the bearer before the await so the non-`Sync` request body is not
    // held across the durable-store lookup (keeps the middleware future `Send`).
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::to_string);
    let tenant = match auth.authorize(bearer.as_deref(), req.uri().path()).await {
        Ok(tenant) => tenant,
        Err(status) => return Err(status),
    };

    let audit_event_id = uuid::Uuid::new_v4();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    req.extensions_mut().insert(tenant.clone());
    // Metering is a no-op unless USAGE_METERING_ENABLED is set; the count
    // belongs to the tenant that authenticated, not to the shared bearer.
    crate::usage_meter::record_for_tenant(
        &tenant.tenant_id,
        crate::usage_meter::UsageKind::ManagedRequest,
    );
    let started = Instant::now();
    let response = next.run(req).await;
    // A priced operation (relay / RWA / settlement) is counted only when it
    // succeeds; a failed attempt is not a billable unit. The generic
    // `ManagedRequest` count above is the request-level tally; this is the
    // operation-level tally the rate card actually prices.
    if response.status().is_success() {
        if let Some(kind) = crate::usage_meter::operation_kind_for_path(&path) {
            crate::usage_meter::record_for_tenant(&tenant.tenant_id, kind);
            crate::usage_meter::persist_operation(&tenant.tenant_id, kind).await;
        }
    }
    info!(
        audit_event_id = %audit_event_id,
        tenant = %auth.sentinel.redact(&tenant.tenant_id),
        tier = %tenant.tier,
        method = %method,
        path = %auth.sentinel.redact(&path),
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis(),
        "Managed Gateway request completed"
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mor_webhook::StoredKey;
    use std::sync::Mutex;

    // `std::env::set_var`/`remove_var` are process-global, so tests that mutate
    // MANAGED_API_KEYS must run serially to avoid racing each other.
    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn fusion_jwt_round_trips_and_verifies() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let token = fusion.issue("tenant-42", "managed", FUSION_JWT_TTL_SECONDS);
        let ctx = fusion.verify(&token).expect("valid token");
        assert_eq!(ctx.tenant_id, "tenant-42");
        assert_eq!(ctx.tier, "managed");
    }

    #[test]
    fn fusion_jwt_accepts_every_subscription_plan_tier() {
        // The activation preflight signs with the plan tier and immediately
        // verifies it; if any plan tier is rejected here, self-serve activation
        // returns 503 for that plan.
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        for tier in ["starter", "indie", "business", "pro", "enterprise"] {
            let token = fusion.issue("tenant-42", tier, FUSION_JWT_TTL_SECONDS);
            let ctx = fusion
                .verify(&token)
                .unwrap_or_else(|_| panic!("plan tier {tier:?} must verify"));
            assert_eq!(ctx.tier, tier);
        }
    }

    #[test]
    fn fusion_jwt_rejects_unknown_tier() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let token = fusion.issue("tenant-42", "root", FUSION_JWT_TTL_SECONDS);
        assert!(matches!(
            fusion.verify(&token),
            Err(JwtError::MissingClaims)
        ));
    }

    #[test]
    fn subscription_lifetime_does_not_become_access_token_lifetime() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let token = fusion.issue("tenant-42", "managed", 30 * 24 * 3600);
        let ctx = fusion
            .verify(&token)
            .expect("short-lived subscription token");
        assert_eq!(ctx.tenant_id, "tenant-42");
        let payload = URL_SAFE_NO_PAD
            .decode(token.split('.').nth(1).unwrap())
            .unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(claims["exp"].as_u64().unwrap() <= now + MAX_FUSION_JWT_REMAINING_TTL_SECONDS);
    }

    #[test]
    fn tenant_identity_is_json_data_and_cannot_inject_claims() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let tenant_id = r#"tenant-42","tier":"strict"#;
        let token = fusion.issue(tenant_id, "managed", FUSION_JWT_TTL_SECONDS);
        let ctx = fusion.verify(&token).expect("escaped tenant identity");
        assert_eq!(ctx.tenant_id, tenant_id);
        assert_eq!(ctx.tier, "managed");
    }

    #[test]
    fn fusion_jwt_rejects_bad_signature() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let token = fusion.issue("tenant-42", "managed", FUSION_JWT_TTL_SECONDS);
        // Corrupt the signature segment.
        let mut parts: Vec<&str> = token.split('.').collect();
        parts[2] = "AAAA";
        assert!(matches!(
            fusion.verify(&format!("{}.{}.{}", parts[0], parts[1], parts[2])),
            Err(JwtError::BadSignature)
        ));
    }

    #[test]
    fn fusion_jwt_rejects_expired_token() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let token = fusion.issue("tenant-42", "managed", 0); // exp = now
        assert!(matches!(fusion.verify(&token), Err(JwtError::Expired)));
    }

    #[test]
    fn fusion_jwt_requires_expiry_and_hs256_header() {
        let fusion = FusionJwt::new(Some("test-fusion-secret".to_string()));
        let unsigned_claims = URL_SAFE_NO_PAD.encode(br#"{"sub":"tenant-42","tier":"managed"}"#);
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let signing_input = format!("{header}.{unsigned_claims}");
        let mut mac = HmacSha256::new_from_slice(b"test-fusion-secret").unwrap();
        mac.update(signing_input.as_bytes());
        let token = format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        );
        assert!(matches!(
            fusion.verify(&token),
            Err(JwtError::MissingClaims)
        ));
    }

    #[test]
    fn registry_authenticates_managed_key_and_legacy_token() {
        let _guard = ENV_MUTEX.lock().unwrap();
        std::env::set_var("MANAGED_API_KEYS", r#"{"cxn_agent_abc":"tenant-7"}"#);
        let registry = TenantKeyRegistry::from_env("legacy-institutional-token");
        let managed = registry.authenticate("cxn_agent_abc").expect("managed key");
        assert_eq!(managed.tenant_id, "tenant-7");
        assert_eq!(managed.tier, "managed");

        let legacy = registry
            .authenticate("legacy-institutional-token")
            .expect("legacy");
        assert_eq!(legacy.tenant_id, "institutional");

        assert!(registry.authenticate("unknown-key").is_none());
        std::env::remove_var("MANAGED_API_KEYS");
    }

    #[test]
    fn sentinel_redacts_live_managed_keys() {
        let _guard = ENV_MUTEX.lock().unwrap();
        std::env::set_var("MANAGED_API_KEYS", r#"{"cxn_agent_secret_999":"tenant-9"}"#);
        let registry = TenantKeyRegistry::from_env("legacy");
        let sentinel = Sentinel::new(registry.secret_values());
        let cleaned = sentinel.redact("Authorization: Bearer cxn_agent_secret_999");
        assert!(!cleaned.contains("cxn_agent_secret_999"));
        assert!(cleaned.contains("[REDACTED]"));
        std::env::remove_var("MANAGED_API_KEYS");
    }

    /// Denials (missing/invalid bearer and rate limit) are recorded to the audit
    /// sink, not just logged, so a security event survives the request.
    #[tokio::test]
    async fn managed_denials_are_audited() {
        let sink = Arc::new(InMemoryAuditSink::new(16));
        // Build the auth state under the env lock, then release it before any
        // await: the state captures env at construction, and a std MutexGuard
        // must not be held across an await point.
        let mut auth = {
            let _guard = ENV_MUTEX.lock().unwrap();
            std::env::set_var("MANAGED_API_KEYS", "{}");
            std::env::set_var("RATE_LIMIT_REQUESTS_PER_MINUTE", "1");
            std::env::remove_var("RATE_LIMIT_BACKEND");
            std::env::remove_var("AUDIT_LOG_PATH");
            let auth = ManagedAuth::from_env_with_store("legacy-institutional-token", None);
            std::env::remove_var("MANAGED_API_KEYS");
            std::env::remove_var("RATE_LIMIT_REQUESTS_PER_MINUTE");
            auth
        };
        auth.audit = sink.clone();

        assert!(matches!(
            auth.authorize(None, "/api/v1/agent/relay").await,
            Err(StatusCode::UNAUTHORIZED)
        ));
        assert_eq!(sink.snapshot()[0].kind, "managed_auth_denied");

        // Limit of 1: the first authorized call passes, the second is limited.
        assert!(auth
            .authorize(Some("legacy-institutional-token"), "/api/v1/agent/relay")
            .await
            .is_ok());
        assert!(matches!(
            auth.authorize(Some("legacy-institutional-token"), "/api/v1/agent/relay")
                .await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        ));
        assert_eq!(sink.snapshot().last().unwrap().kind, "managed_rate_limited");
    }

    /// A webhook-minted key is stored only as a SHA-256 hash in the durable
    /// store; the managed-auth path must resolve it by hash so a fresh mint
    /// authorizes without any `MANAGED_API_KEYS` env reload.
    #[tokio::test]
    async fn durable_store_resolves_webhook_minted_key() {
        struct OneKeyStore(StoredKey);
        #[async_trait::async_trait]
        impl KeyStore for OneKeyStore {
            async fn apply_event_atomic(
                &self,
                _event: &crate::mor_webhook::SubscriptionEvent,
            ) -> Result<crate::mor_webhook::ApplyOutcome, String> {
                Err("read-only authentication fixture cannot apply billing events".into())
            }
            async fn record_event(
                &self,
                _e: &str,
                _t: &str,
                _tenant: &str,
            ) -> Result<bool, String> {
                Ok(true)
            }
            async fn revoke_active(&self, _tenant: &str) -> Result<u64, String> {
                Ok(0)
            }
            async fn mint_key(&self, _tenant: &str, _h: &str, _tier: &str) -> Result<(), String> {
                Ok(())
            }
            async fn active_key(&self, _tenant: &str) -> Result<Option<StoredKey>, String> {
                Ok(None)
            }
            async fn active_key_by_hash(&self, hash: &str) -> Result<Option<StoredKey>, String> {
                Ok((self.0.api_key_hash == hash).then(|| self.0.clone()))
            }
        }

        let minted = "cxn_agent_0123456789abcdef0123456789abcdef";
        let store: Arc<dyn KeyStore> = Arc::new(OneKeyStore(StoredKey {
            tenant_id: "tenant-store".into(),
            api_key_hash: hash_key(minted),
            tier: "indie".into(),
        }));
        let auth = {
            let _guard = ENV_MUTEX.lock().unwrap();
            std::env::remove_var("MANAGED_API_KEYS");
            ManagedAuth::from_env_with_store("legacy", Some(store))
        };

        let ctx = auth.authenticate_bearer(minted).await.expect("minted key");
        assert_eq!(ctx.tenant_id, "tenant-store");
        assert_eq!(ctx.tier, "indie");

        // An unknown key, and a non-managed-prefixed key, are rejected.
        assert!(auth
            .authenticate_bearer("cxn_agent_unknown")
            .await
            .is_none());
        assert!(auth
            .authenticate_bearer("not-a-managed-key")
            .await
            .is_none());
    }
}
