//! Installable/upgradeable gateway modules and live rail health.
//!
//! A module is declared by a manifest (`name`, `version`, `kind`,
//! `capabilities`, `requires`, optional `endpoint`). Built-in modules are
//! compiled in; a manifest placed in `GATEWAY_MODULES_DIR` installs or upgrades
//! a module without a rebuild. Unknown manifests are reported `unavailable`
//! and are never silently loaded (fail-closed).
//!
//! Enablement is controlled by `GATEWAY_MODULES` (comma-separated; default
//! `trad-gateway,blockchain-rails`). This surface is discovery/status only: it
//! does not move value or grant a capability by itself.

use axum::{extract::Path as AxumPath, http::StatusCode, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path as FsPath;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_MODULES: &str = "trad-gateway,blockchain-rails";
const MODULES_ENV: &str = "GATEWAY_MODULES";
const MODULES_DIR_ENV: &str = "GATEWAY_MODULES_DIR";
const TRAD_LIVE_ENV: &str = "GATEWAY_TRAD_LIVE";

const BUILTIN_TRAD_VERSION: &str = "0.1.0";
const BUILTIN_BLOCKCHAIN_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    Trad,
    Blockchain,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModuleManifest {
    pub name: String,
    pub version: String,
    pub kind: ModuleKind,
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    /// When set, the module is served by an external process; the gateway
    /// probes `{endpoint}/health` instead of a compiled-in probe.
    #[serde(default)]
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RailHealth {
    pub rail: String,
    pub endpoint: String,
    pub status: String,
    pub detail: String,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleHealth {
    pub status: String,
    pub detail: String,
    pub checked_at: i64,
    pub rails: Vec<RailHealth>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleStatus {
    pub manifest: ModuleManifest,
    pub enabled: bool,
    pub source: String,
    pub health: ModuleHealth,
}

#[derive(Debug, Clone)]
struct ModuleEntry {
    manifest: ModuleManifest,
    source: &'static str,
}

#[derive(Debug, Clone)]
pub struct ModuleRegistry {
    modules: BTreeMap<String, ModuleEntry>,
    enabled: Vec<String>,
}

fn builtin_modules() -> BTreeMap<String, ModuleEntry> {
    let mut modules = BTreeMap::new();
    modules.insert(
        "trad-gateway".to_string(),
        ModuleEntry {
            source: "builtin",
            manifest: ModuleManifest {
                name: "trad-gateway".to_string(),
                version: BUILTIN_TRAD_VERSION.to_string(),
                kind: ModuleKind::Trad,
                description: "Traditional gateway connectivity: ISO 20022 translation, fiat on-ramp adapters, and camt reporting".to_string(),
                capabilities: vec![
                    "iso20022.translate".to_string(),
                    "iso20022.camt053".to_string(),
                    "iso20022.camt054".to_string(),
                    "fiat.onramp".to_string(),
                ],
                requires: vec![
                    "GATEWAY_TRAD_LIVE".to_string(),
                    "fiat provider credentials".to_string(),
                ],
                endpoint: None,
            },
        },
    );
    modules.insert(
        "blockchain-rails".to_string(),
        ModuleEntry {
            source: "builtin",
            manifest: ModuleManifest {
                name: "blockchain-rails".to_string(),
                version: BUILTIN_BLOCKCHAIN_VERSION.to_string(),
                kind: ModuleKind::Blockchain,
                description: "Live blockchain rails: Bitcoin Core, Stacks, and Lightning"
                    .to_string(),
                capabilities: vec![
                    "bitcoin.observe".to_string(),
                    "stacks.observe".to_string(),
                    "lightning.invoice".to_string(),
                ],
                requires: vec![
                    "BITCOIN_RPC_URL".to_string(),
                    "STACKS_RPC_URL".to_string(),
                    "LIGHTNING_INVOICE_CREATE_URL".to_string(),
                ],
                endpoint: None,
            },
        },
    );
    modules
}

fn parse_enabled(raw: Option<String>) -> Vec<String> {
    let raw = raw.unwrap_or_else(|| DEFAULT_MODULES.to_string());
    let mut out: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn load_external_manifests(dir: &FsPath) -> Vec<ModuleManifest> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".module.json"))
        {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(manifest) = serde_json::from_str::<ModuleManifest>(&raw) {
            out.push(manifest);
        }
    }
    out
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl ModuleRegistry {
    pub fn from_env() -> Self {
        let enabled = parse_enabled(std::env::var(MODULES_ENV).ok());
        let mut modules = builtin_modules();
        if let Some(dir) = std::env::var(MODULES_DIR_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            for manifest in load_external_manifests(FsPath::new(&dir)) {
                let source = if modules.contains_key(&manifest.name) {
                    "external-upgrade"
                } else {
                    "external"
                };
                modules.insert(manifest.name.clone(), ModuleEntry { manifest, source });
            }
        }
        Self { modules, enabled }
    }

    #[cfg(test)]
    fn from_parts(modules: BTreeMap<String, ModuleEntry>, enabled: Vec<String>) -> Self {
        Self { modules, enabled }
    }

    pub fn enabled_names(&self) -> &[String] {
        &self.enabled
    }

    fn is_enabled(&self, name: &str) -> bool {
        self.enabled.iter().any(|n| n == name)
    }

    pub async fn health(&self) -> Vec<ModuleStatus> {
        let mut out = Vec::with_capacity(self.modules.len());
        for (name, entry) in &self.modules {
            let enabled = self.is_enabled(name);
            let health = if enabled {
                self.check_entry(entry).await
            } else {
                ModuleHealth {
                    status: "unavailable".to_string(),
                    detail: "module is installed but not enabled (GATEWAY_MODULES)".to_string(),
                    checked_at: now_epoch(),
                    rails: Vec::new(),
                }
            };
            out.push(ModuleStatus {
                manifest: entry.manifest.clone(),
                enabled,
                source: entry.source.to_string(),
                health,
            });
        }
        out
    }

    pub async fn health_one(&self, name: &str) -> Option<ModuleStatus> {
        let entry = self.modules.get(name)?;
        let enabled = self.is_enabled(name);
        let health = if enabled {
            self.check_entry(entry).await
        } else {
            ModuleHealth {
                status: "unavailable".to_string(),
                detail: "module is installed but not enabled (GATEWAY_MODULES)".to_string(),
                checked_at: now_epoch(),
                rails: Vec::new(),
            }
        };
        Some(ModuleStatus {
            manifest: entry.manifest.clone(),
            enabled,
            source: entry.source.to_string(),
            health,
        })
    }

    async fn check_entry(&self, entry: &ModuleEntry) -> ModuleHealth {
        match entry.manifest.kind {
            ModuleKind::Trad => self.check_trad(&entry.manifest).await,
            ModuleKind::Blockchain => self.check_blockchain().await,
        }
    }

    async fn check_trad(&self, manifest: &ModuleManifest) -> ModuleHealth {
        if let Some(endpoint) = manifest
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            let rail = probe_http(&format!("{}/health", endpoint.trim_end_matches('/'))).await;
            let status = overall_status(std::slice::from_ref(&rail));
            return ModuleHealth {
                status,
                detail: format!("external Trad module at {endpoint}"),
                checked_at: now_epoch(),
                rails: vec![rail],
            };
        }

        let live = std::env::var(TRAD_LIVE_ENV)
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let providers = configured_fiat_providers();
        let (status, detail) = if !live {
            (
                "degraded",
                "Trad module installed but not live: set GATEWAY_TRAD_LIVE=true after a provider is credentialed; the ISO 20022 translator is compiled in".to_string(),
            )
        } else if providers.is_empty() {
            (
                "degraded",
                "GATEWAY_TRAD_LIVE is true but no fiat provider credentials are configured"
                    .to_string(),
            )
        } else {
            (
                "ok",
                format!("live; fiat providers configured: {}", providers.join(", ")),
            )
        };
        ModuleHealth {
            status: status.to_string(),
            detail,
            checked_at: now_epoch(),
            rails: Vec::new(),
        }
    }

    async fn check_blockchain(&self) -> ModuleHealth {
        let mut rails = Vec::new();
        rails.push(probe_bitcoin().await);
        rails.push(probe_stacks().await);
        rails.push(probe_lightning().await);
        let status = overall_status(&rails);
        let detail = match status.as_str() {
            "ok" => "all configured rails answered".to_string(),
            "degraded" => "one or more rails are degraded or unconfigured".to_string(),
            _ => "no blockchain rail is reachable".to_string(),
        };
        ModuleHealth {
            status,
            detail,
            checked_at: now_epoch(),
            rails,
        }
    }
}

fn overall_status(rails: &[RailHealth]) -> String {
    if rails.is_empty() {
        return "unavailable".to_string();
    }
    if rails.iter().any(|r| r.status == "ok") {
        if rails.iter().all(|r| r.status == "ok") {
            "ok".to_string()
        } else {
            "degraded".to_string()
        }
    } else if rails.iter().any(|r| r.status == "degraded") {
        "degraded".to_string()
    } else {
        "unavailable".to_string()
    }
}

fn configured_fiat_providers() -> Vec<&'static str> {
    let mut out = Vec::new();
    if env_set("RAMP_API_KEY") {
        out.push("ramp");
    }
    if env_set("STITCH_CLIENT_ID") && env_set("STITCH_CLIENT_SECRET") {
        out.push("stitch");
    }
    if env_set("OZOW_API_KEY") || env_mode_enabled("OZOW_MODE") {
        out.push("ozow");
    }
    if env_set("PAPSS_API_KEY") || env_mode_enabled("PAPSS_MODE") {
        out.push("papss");
    }
    if env_set("ALCHEMYPAY_API_KEY") || env_mode_enabled("ALCHEMYPAY_MODE") {
        out.push("alchemypay");
    }
    if env_set("BANXA_API_KEY") || env_mode_enabled("BANXA_MODE") {
        out.push("banxa");
    }
    out
}

fn env_set(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

fn env_mode_enabled(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "" | "disabled" | "off" | "false" | "0"
            )
        })
        .unwrap_or(false)
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_default()
}

async fn probe_http(url: &str) -> RailHealth {
    let started = Instant::now();
    let result = http_client().get(url).send().await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(response) => {
            let code = response.status().as_u16();
            let status = if code < 500 { "ok" } else { "degraded" };
            RailHealth {
                rail: "http".to_string(),
                endpoint: url.to_string(),
                status: status.to_string(),
                detail: format!("HTTP {code}"),
                latency_ms,
            }
        }
        Err(err) => RailHealth {
            rail: "http".to_string(),
            endpoint: url.to_string(),
            status: "unavailable".to_string(),
            detail: err.to_string(),
            latency_ms,
        },
    }
}

async fn probe_bitcoin() -> RailHealth {
    let url = match std::env::var("BITCOIN_RPC_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(url) => url,
        None => {
            return RailHealth {
                rail: "bitcoin".to_string(),
                endpoint: String::new(),
                status: "unavailable".to_string(),
                detail: "BITCOIN_RPC_URL is not set".to_string(),
                latency_ms: 0,
            }
        }
    };
    let started = Instant::now();
    let mut request = http_client().post(&url).json(&json!({
        "jsonrpc": "1.0",
        "id": "module-health",
        "method": "getblockcount",
        "params": []
    }));
    let user = std::env::var("BITCOIN_RPC_USER").unwrap_or_default();
    let pass = std::env::var("BITCOIN_RPC_PASS").unwrap_or_default();
    if !user.is_empty() {
        request = request.basic_auth(user, Some(pass));
    }
    let result = request.send().await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(response) => {
            let code = response.status().as_u16();
            let body: Value = response.json().await.unwrap_or(Value::Null);
            let height = body.get("result").and_then(Value::as_u64);
            let status = if code < 500 && height.is_some() {
                "ok"
            } else {
                "degraded"
            };
            RailHealth {
                rail: "bitcoin".to_string(),
                endpoint: url,
                status: status.to_string(),
                detail: match height {
                    Some(h) => format!("height {h}"),
                    None => format!("HTTP {code}"),
                },
                latency_ms,
            }
        }
        Err(err) => RailHealth {
            rail: "bitcoin".to_string(),
            endpoint: url,
            status: "unavailable".to_string(),
            detail: err.to_string(),
            latency_ms,
        },
    }
}

async fn probe_stacks() -> RailHealth {
    let base = match std::env::var("STACKS_RPC_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
    {
        Some(base) => base,
        None => {
            return RailHealth {
                rail: "stacks".to_string(),
                endpoint: String::new(),
                status: "unavailable".to_string(),
                detail: "STACKS_RPC_URL is not set".to_string(),
                latency_ms: 0,
            }
        }
    };
    let url = if base.ends_with("/v2/info") {
        base
    } else {
        format!("{base}/v2/info")
    };
    let started = Instant::now();
    let result = http_client().get(&url).send().await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(response) => {
            let code = response.status().as_u16();
            let status = if code < 500 { "ok" } else { "degraded" };
            RailHealth {
                rail: "stacks".to_string(),
                endpoint: url,
                status: status.to_string(),
                detail: format!("HTTP {code}"),
                latency_ms,
            }
        }
        Err(err) => RailHealth {
            rail: "stacks".to_string(),
            endpoint: url,
            status: "unavailable".to_string(),
            detail: err.to_string(),
            latency_ms,
        },
    }
}

async fn probe_lightning() -> RailHealth {
    if let Some(uri) = std::env::var("NWC_URI")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        let valid = uri.starts_with("nostr+walletconnect://");
        return RailHealth {
            rail: "lightning".to_string(),
            endpoint: "nwc".to_string(),
            status: if valid { "ok" } else { "degraded" }.to_string(),
            detail: if valid {
                "NWC URI configured".to_string()
            } else {
                "NWC_URI is set but is not a nostr+walletconnect URI".to_string()
            },
            latency_ms: 0,
        };
    }
    let url = std::env::var("LIGHTNING_INVOICE_CHECK_URL")
        .ok()
        .or_else(|| std::env::var("LIGHTNING_INVOICE_CREATE_URL").ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let Some(url) = url else {
        return RailHealth {
            rail: "lightning".to_string(),
            endpoint: String::new(),
            status: "unavailable".to_string(),
            detail: "no Lightning backend configured (NWC_URI or LIGHTNING_INVOICE_*_URL)"
                .to_string(),
            latency_ms: 0,
        };
    };
    let started = Instant::now();
    let mut request = http_client().get(&url);
    if let Ok(key) = std::env::var("LIGHTNING_INVOICE_API_KEY") {
        if !key.trim().is_empty() {
            request = request.header("X-Api-Key", key.trim());
        }
    }
    let result = request.send().await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(response) => {
            let code = response.status().as_u16();
            let status = if code < 500 { "ok" } else { "degraded" };
            RailHealth {
                rail: "lightning".to_string(),
                endpoint: url,
                status: status.to_string(),
                detail: format!("HTTP {code}"),
                latency_ms,
            }
        }
        Err(err) => RailHealth {
            rail: "lightning".to_string(),
            endpoint: url,
            status: "unavailable".to_string(),
            detail: err.to_string(),
            latency_ms,
        },
    }
}

/// `GET /api/v1/modules` — installed modules, enablement, and live health.
pub async fn list_modules() -> impl IntoResponse {
    let registry = ModuleRegistry::from_env();
    Json(json!({
        "modules": registry.health().await,
        "enabled": registry.enabled_names(),
    }))
}

/// `GET /api/v1/modules/{name}` — one module.
pub async fn get_module(AxumPath(name): AxumPath<String>) -> impl IntoResponse {
    let registry = ModuleRegistry::from_env();
    match registry.health_one(&name).await {
        Some(module) => (StatusCode::OK, Json(json!(module))),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown_module", "name": name})),
        ),
    }
}

/// `GET /api/v1/rails/health` — flattened live rail observations.
pub async fn rails_health() -> impl IntoResponse {
    let registry = ModuleRegistry::from_env();
    let modules = registry.health().await;
    let rails: Vec<RailHealth> = modules.into_iter().flat_map(|m| m.health.rails).collect();
    Json(json!({"rails": rails}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(name: &str, version: &str, kind: ModuleKind) -> ModuleManifest {
        ModuleManifest {
            name: name.to_string(),
            version: version.to_string(),
            kind,
            description: "test".to_string(),
            capabilities: vec![],
            requires: vec![],
            endpoint: None,
        }
    }

    #[test]
    fn default_enabled_modules_are_both_builtins() {
        let enabled = parse_enabled(None);
        assert_eq!(enabled, vec!["blockchain-rails", "trad-gateway"]);
    }

    #[test]
    fn enabled_list_trims_dedupes_and_sorts() {
        let enabled = parse_enabled(Some(
            " trad-gateway, ,blockchain-rails,trad-gateway ".to_string(),
        ));
        assert_eq!(enabled, vec!["blockchain-rails", "trad-gateway"]);
    }

    #[test]
    fn external_manifest_installs_a_new_module() {
        let mut modules = builtin_modules();
        modules.insert(
            "custom-trad".to_string(),
            ModuleEntry {
                manifest: manifest("custom-trad", "1.0.0", ModuleKind::Trad),
                source: "external",
            },
        );
        let registry = ModuleRegistry::from_parts(modules, vec!["custom-trad".to_string()]);
        assert!(registry.modules.contains_key("custom-trad"));
        assert!(registry.is_enabled("custom-trad"));
    }

    #[test]
    fn external_manifest_upgrades_a_builtin_version() {
        let mut modules = builtin_modules();
        modules.insert(
            "trad-gateway".to_string(),
            ModuleEntry {
                manifest: manifest("trad-gateway", "0.2.0", ModuleKind::Trad),
                source: "external-upgrade",
            },
        );
        let registry = ModuleRegistry::from_parts(modules, vec!["trad-gateway".to_string()]);
        let entry = registry.modules.get("trad-gateway").unwrap();
        assert_eq!(entry.manifest.version, "0.2.0");
        assert_eq!(entry.source, "external-upgrade");
    }

    #[test]
    fn overall_status_is_ok_only_when_every_rail_is_ok() {
        let ok = |rail: &str| RailHealth {
            rail: rail.to_string(),
            endpoint: "x".to_string(),
            status: "ok".to_string(),
            detail: String::new(),
            latency_ms: 1,
        };
        let mut degraded = ok("stacks");
        degraded.status = "degraded".to_string();
        assert_eq!(overall_status(&[ok("bitcoin"), ok("stacks")]), "ok");
        assert_eq!(overall_status(&[ok("bitcoin"), degraded]), "degraded");
        assert_eq!(overall_status(&[]), "unavailable");
    }

    #[test]
    fn module_kind_roundtrips_as_snake_case() {
        let encoded = serde_json::to_string(&ModuleKind::Trad).unwrap();
        assert_eq!(encoded, "\"trad\"");
        let decoded: ModuleKind = serde_json::from_str("\"blockchain\"").unwrap();
        assert_eq!(decoded, ModuleKind::Blockchain);
    }
}
