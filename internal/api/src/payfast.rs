//! Payfast hosted checkout and ITN verification.
//!
//! Payfast is a South African processor. The checkout is a signed form POST to
//! `/eng/process`; the payment result arrives as an ITN form POST. Both use an
//! MD5 signature over the non-blank fields in a defined order, with the
//! merchant passphrase appended when one is configured.
//!
//! The entitlement path is the same as the Paystack rail: checkout creates a
//! one-time claim, the ITN marks it paid, and the browser exchanges the claim
//! token for a key. The amount is always server-side.

use crate::paystack_checkout::{mint_managed_key, public_endpoint, ClaimResponse};
use axum::body::Bytes;
use axum::extract::Json;
use axum::http::StatusCode;
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const DEFAULT_LIVE_BASE: &str = "https://www.payfast.co.za";
const DEFAULT_SANDBOX_BASE: &str = "https://sandbox.payfast.co.za";
const DEFAULT_ITEM_NAME: &str = "Conxian managed gateway";
const DEFAULT_ALLOWED_CALLBACK_ORIGINS: &str = "https://www.conxian-labs.com";
const CHECKOUT_ENABLED_ENV: &str = "PAYFAST_CHECKOUT_ENABLED";
/// Payfast supports delayed EFT, so the claim survives longer than a card
/// checkout. The browser return page normally arrives within minutes.
const CLAIM_TTL_SECONDS: i32 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayfastConfig {
    pub merchant_id: String,
    pub merchant_key: String,
    pub passphrase: Option<String>,
    pub amount_minor: i64,
    pub item_name: String,
    pub sandbox: bool,
    pub base_url: String,
    pub validate_url: String,
    pub return_url: String,
    pub cancel_url: String,
    pub notify_url: String,
}

impl PayfastConfig {
    /// Returns `None` when the rail is not configured, so the route fails
    /// closed instead of starting a checkout it cannot price or complete.
    pub fn from_env() -> Option<Self> {
        let merchant_id = env_nonempty("PAYFAST_MERCHANT_ID")?;
        let merchant_key = env_nonempty("PAYFAST_MERCHANT_KEY")?;
        let amount_minor = env_nonempty("PAYFAST_AMOUNT_MINOR")?
            .parse::<i64>()
            .ok()
            .filter(|value| *value > 0)?;
        let sandbox = std::env::var("PAYFAST_SANDBOX")
            .ok()
            .map(|value| parse_flag(&value))
            .unwrap_or(true);
        let base_url = env_nonempty("PAYFAST_BASE_URL").unwrap_or_else(|| {
            if sandbox {
                DEFAULT_SANDBOX_BASE.to_string()
            } else {
                DEFAULT_LIVE_BASE.to_string()
            }
        });
        let base_url = base_url.trim_end_matches('/').to_string();
        let validate_url = env_nonempty("PAYFAST_VALIDATE_URL")
            .unwrap_or_else(|| format!("{base_url}/eng/query/validate"));
        let public_base = env_nonempty("PUBLIC_BASE_URL")
            .or_else(|| env_nonempty("MANAGED_GATEWAY_ENDPOINT"))
            .unwrap_or_else(|| "https://api.conxian-labs.com".to_string());
        let return_url = env_nonempty("PAYFAST_RETURN_URL")
            .unwrap_or_else(|| "https://www.conxian-labs.com/billing/complete".to_string());
        let cancel_url = env_nonempty("PAYFAST_CANCEL_URL").unwrap_or_else(|| return_url.clone());
        let notify_url = env_nonempty("PAYFAST_NOTIFY_URL").unwrap_or_else(|| {
            format!(
                "{}/api/v1/billing/payfast/itn",
                public_base.trim_end_matches('/')
            )
        });
        let item_name =
            env_nonempty("PAYFAST_ITEM_NAME").unwrap_or_else(|| DEFAULT_ITEM_NAME.to_string());
        Some(Self {
            merchant_id,
            merchant_key,
            passphrase: env_nonempty("PAYFAST_PASSPHRASE"),
            amount_minor,
            item_name,
            sandbox,
            base_url,
            validate_url,
            return_url,
            cancel_url,
            notify_url,
        })
    }

    pub fn action_url(&self) -> String {
        format!("{}/eng/process", self.base_url)
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Payfast checkout is opt-in, matching the Paystack rail.
pub fn checkout_enabled() -> bool {
    std::env::var(CHECKOUT_ENABLED_ENV)
        .ok()
        .map(|value| parse_flag(&value))
        .unwrap_or(false)
}

fn hash_claim_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Payfast's form encoding: uppercase percent escapes and `+` for spaces.
/// PHP `urlencode` also escapes `~`, which the generic encoder leaves alone.
fn encode(value: &str) -> String {
    urlencoding::encode(value.trim())
        .replace("%20", "+")
        .replace('~', "%7E")
}

/// MD5 of the non-blank `name=value` pairs in the supplied order, with the
/// passphrase appended as the final pair when present.
pub fn sign_fields(fields: &[(String, String)], passphrase: Option<&str>) -> String {
    let mut parts = Vec::new();
    for (name, value) in fields {
        if value.trim().is_empty() {
            continue;
        }
        parts.push(format!("{name}={}", encode(value)));
    }
    if let Some(passphrase) = passphrase.filter(|value| !value.trim().is_empty()) {
        parts.push(format!("passphrase={}", encode(passphrase)));
    }
    hex::encode(Md5::digest(parts.join("&").as_bytes()))
}

pub fn format_amount_minor(minor: i64) -> String {
    format!("{}.{:02}", minor / 100, (minor % 100).abs())
}

pub fn parse_amount_minor(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') {
        return None;
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if !whole.chars().all(|c| c.is_ascii_digit()) || !fraction.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let whole: i64 = whole.parse().ok()?;
    let mut fraction = fraction.to_string();
    fraction.truncate(2);
    while fraction.len() < 2 {
        fraction.push('0');
    }
    let fraction: i64 = fraction.parse().ok()?;
    whole.checked_mul(100)?.checked_add(fraction)
}

#[derive(Debug, Deserialize)]
pub struct CheckoutRequest {
    pub tenant_id: String,
    pub email: String,
    #[serde(default)]
    pub name_first: Option<String>,
    #[serde(default)]
    pub name_last: Option<String>,
    #[serde(default)]
    pub callback_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PayfastField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Serialize)]
pub struct CheckoutResponse {
    pub action_url: String,
    pub fields: Vec<PayfastField>,
    pub m_payment_id: String,
    pub claim_token: String,
    pub mode: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct ClaimRequest {
    pub claim_token: String,
    pub m_payment_id: String,
}

/// Builds the signed checkout form fields in Payfast's documented order.
pub fn checkout_fields(
    config: &PayfastConfig,
    req: &CheckoutRequest,
    m_payment_id: &str,
    return_url: &str,
    cancel_url: &str,
) -> Vec<(String, String)> {
    let name_first = req
        .name_first
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Conxian");
    let name_last = req
        .name_last
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Customer");
    let mut fields = vec![
        ("merchant_id".to_string(), config.merchant_id.clone()),
        ("merchant_key".to_string(), config.merchant_key.clone()),
        ("return_url".to_string(), return_url.to_string()),
        ("cancel_url".to_string(), cancel_url.to_string()),
        ("notify_url".to_string(), config.notify_url.clone()),
        ("name_first".to_string(), name_first.to_string()),
        ("name_last".to_string(), name_last.to_string()),
        ("email_address".to_string(), req.email.clone()),
        ("m_payment_id".to_string(), m_payment_id.to_string()),
        (
            "amount".to_string(),
            format_amount_minor(config.amount_minor),
        ),
        ("item_name".to_string(), config.item_name.clone()),
        ("custom_str1".to_string(), req.tenant_id.clone()),
        ("email_confirmation".to_string(), "1".to_string()),
        ("confirmation_address".to_string(), req.email.clone()),
    ];
    let signature = sign_fields(&fields, config.passphrase.as_deref());
    fields.push(("signature".to_string(), signature));
    fields
}

fn allowed_origins() -> Vec<String> {
    std::env::var("PAYFAST_ALLOWED_CALLBACK_ORIGINS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ALLOWED_CALLBACK_ORIGINS.to_string())
        .split(',')
        .map(|value| value.trim().trim_end_matches('/').to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

fn checked_return_url(candidate: Option<&str>, configured: &str) -> Result<String, ()> {
    let raw = candidate
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(configured);
    let parsed = reqwest::Url::parse(raw).map_err(|_| ())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(());
    }
    let host = parsed.host_str().ok_or(())?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };
    let allowed = allowed_origins();
    if !allowed.contains(&origin.to_ascii_lowercase()) {
        return Err(());
    }
    if parsed.scheme() != "https"
        && !allowed
            .iter()
            .any(|item| item == &origin.to_ascii_lowercase() && item.starts_with("http://"))
    {
        return Err(());
    }
    Ok(parsed.to_string())
}

/// `POST /api/v1/billing/payfast/checkout` — create a signed Payfast form.
pub(crate) async fn checkout_handler(
    Json(req): Json<CheckoutRequest>,
) -> Result<Json<CheckoutResponse>, (StatusCode, String)> {
    if req.tenant_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "tenant_id is required".to_string()));
    }
    if !req.email.contains('@') {
        return Err((
            StatusCode::BAD_REQUEST,
            "a valid email is required".to_string(),
        ));
    }
    let config = PayfastConfig::from_env().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "Payfast checkout is not configured".to_string(),
    ))?;
    if !checkout_enabled() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Payfast checkout is not enabled".to_string(),
        ));
    }
    let store = crate::payfast_claim_store::global().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "Payfast key claims are not configured".to_string(),
    ))?;
    let return_url =
        checked_return_url(req.callback_url.as_deref(), &config.return_url).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                "callback_url is not allowed".to_string(),
            )
        })?;
    let cancel_url =
        checked_return_url(req.callback_url.as_deref(), &config.cancel_url).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                "callback_url is not allowed".to_string(),
            )
        })?;

    let m_payment_id = format!("cxpf_{}", uuid::Uuid::new_v4().simple());
    let claim_token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    store
        .create(
            &hash_claim_token(&claim_token),
            &req.tenant_id,
            &m_payment_id,
            config.amount_minor,
            CLAIM_TTL_SECONDS,
        )
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Payfast key claims are temporarily unavailable".to_string(),
            )
        })?;

    let fields = checkout_fields(&config, &req, &m_payment_id, &return_url, &cancel_url)
        .into_iter()
        .map(|(name, value)| PayfastField { name, value })
        .collect();
    Ok(Json(CheckoutResponse {
        action_url: config.action_url(),
        fields,
        m_payment_id,
        claim_token,
        mode: "oneoff",
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItnPayment {
    pub m_payment_id: String,
    pub pf_payment_id: String,
    pub amount_minor: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItnError {
    MissingSignature,
    InvalidSignature,
    WrongMerchant,
    NotComplete,
    MissingField,
}

/// ITN signatures cover the fields in the exact order Payfast sent them, up to
/// the `signature` field. Re-ordering changes the hash, so never sort an ITN.
pub fn verify_itn_signature(
    fields: &[(String, String)],
    passphrase: Option<&str>,
) -> Result<(), ItnError> {
    let mut signed = Vec::new();
    let mut provided = None;
    for (name, value) in fields {
        if name == "signature" {
            provided = Some(value.trim());
            break;
        }
        if !value.trim().is_empty() {
            signed.push((name.clone(), value.clone()));
        }
    }
    let provided = provided.ok_or(ItnError::MissingSignature)?;
    let expected = sign_fields(&signed, passphrase);
    if expected.len() == provided.len()
        && expected.as_bytes().ct_eq(provided.as_bytes()).unwrap_u8() == 1
    {
        Ok(())
    } else {
        Err(ItnError::InvalidSignature)
    }
}

pub fn validate_itn_fields(
    fields: &[(String, String)],
    config: &PayfastConfig,
) -> Result<ItnPayment, ItnError> {
    let get = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    };
    if get("merchant_id") != Some(config.merchant_id.as_str()) {
        return Err(ItnError::WrongMerchant);
    }
    if get("payment_status") != Some("COMPLETE") {
        return Err(ItnError::NotComplete);
    }
    let m_payment_id = get("m_payment_id").ok_or(ItnError::MissingField)?;
    let pf_payment_id = get("pf_payment_id").ok_or(ItnError::MissingField)?;
    let amount_minor = parse_amount_minor(get("amount_gross").ok_or(ItnError::MissingField)?)
        .ok_or(ItnError::MissingField)?;
    Ok(ItnPayment {
        m_payment_id: m_payment_id.to_string(),
        pf_payment_id: pf_payment_id.to_string(),
        amount_minor,
    })
}

/// Server-to-server confirmation. Payfast answers the literal body `VALID`.
pub async fn confirm_with_payfast(validate_url: &str, raw_body: &[u8]) -> bool {
    let client = reqwest::Client::new();
    match client
        .post(validate_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(raw_body.to_vec())
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response
            .text()
            .await
            .map(|body| body.trim() == "VALID")
            .unwrap_or(false),
        _ => false,
    }
}

/// `POST /api/v1/billing/payfast/itn` — verify a Payfast notification.
pub(crate) async fn itn_handler(body: Bytes) -> StatusCode {
    let config = match PayfastConfig::from_env() {
        Some(config) => config,
        None => return StatusCode::SERVICE_UNAVAILABLE,
    };
    let store = match crate::payfast_claim_store::global() {
        Some(store) => store,
        None => return StatusCode::SERVICE_UNAVAILABLE,
    };
    let fields: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
    if verify_itn_signature(&fields, config.passphrase.as_deref()).is_err() {
        return StatusCode::BAD_REQUEST;
    }
    let payment = match validate_itn_fields(&fields, &config) {
        Ok(payment) => payment,
        Err(_) => return StatusCode::BAD_REQUEST,
    };
    if !confirm_with_payfast(&config.validate_url, &body).await {
        return StatusCode::BAD_GATEWAY;
    }
    match store
        .mark_paid(
            &payment.m_payment_id,
            &payment.pf_payment_id,
            payment.amount_minor,
        )
        .await
    {
        Ok(crate::payfast_claim_store::MarkPaidOutcome::Paid)
        | Ok(crate::payfast_claim_store::MarkPaidOutcome::AlreadyPaid) => StatusCode::OK,
        Ok(crate::payfast_claim_store::MarkPaidOutcome::AmountMismatch)
        | Ok(crate::payfast_claim_store::MarkPaidOutcome::Conflict) => StatusCode::BAD_REQUEST,
        Ok(crate::payfast_claim_store::MarkPaidOutcome::NotFound) => StatusCode::NOT_FOUND,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `POST /api/v1/billing/payfast/claim` — exchange a paid claim for a key.
pub(crate) async fn claim_handler(
    Json(req): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, (StatusCode, String)> {
    let claim_token = req.claim_token.trim();
    if claim_token.len() < 32 || claim_token.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, "invalid claim token".to_string()));
    }
    if req.m_payment_id.trim().is_empty() || req.m_payment_id.len() > 128 {
        return Err((StatusCode::BAD_REQUEST, "invalid m_payment_id".to_string()));
    }
    let store = crate::payfast_claim_store::global().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "Payfast key claims are not configured".to_string(),
    ))?;
    let claim_hash = hash_claim_token(claim_token);
    let tenant_id = store
        .paid_tenant(&claim_hash, req.m_payment_id.trim())
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "claim lookup failed".to_string(),
            )
        })?
        .ok_or((
            StatusCode::NOT_FOUND,
            "claim not found, unpaid, or expired".to_string(),
        ))?;
    let consumed = store
        .mark_claimed(&claim_hash, req.m_payment_id.trim())
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "claim consume failed".to_string(),
            )
        })?;
    if !consumed {
        return Err((StatusCode::CONFLICT, "claim already used".to_string()));
    }
    let api_key = match mint_managed_key(&tenant_id).await {
        Ok(key) => key,
        Err(error) => {
            let _ = store.reopen(&claim_hash).await;
            return Err(error);
        }
    };
    Ok(Json(ClaimResponse {
        tenant_id: tenant_id.clone(),
        api_key,
        endpoint_url: public_endpoint(&tenant_id),
        tier: "managed",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> PayfastConfig {
        PayfastConfig {
            merchant_id: "10000100".to_string(),
            merchant_key: "46f0cd694581a".to_string(),
            passphrase: Some("jt7NOE43FZPn".to_string()),
            amount_minor: 40_000,
            item_name: DEFAULT_ITEM_NAME.to_string(),
            sandbox: true,
            base_url: DEFAULT_SANDBOX_BASE.to_string(),
            validate_url: format!("{DEFAULT_SANDBOX_BASE}/eng/query/validate"),
            return_url: "https://example.test/done".to_string(),
            cancel_url: "https://example.test/cancel".to_string(),
            notify_url: "https://api.example.test/api/v1/billing/payfast/itn".to_string(),
        }
    }

    fn request() -> CheckoutRequest {
        CheckoutRequest {
            tenant_id: "tenant-1".to_string(),
            email: "buyer@example.test".to_string(),
            name_first: None,
            name_last: None,
            callback_url: None,
        }
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    #[test]
    fn signature_is_order_sensitive() {
        let first = sign_fields(&[pair("a", "1"), pair("b", "2")], None);
        let second = sign_fields(&[pair("b", "2"), pair("a", "1")], None);
        assert_ne!(first, second);
        assert_eq!(first.len(), 32);
    }

    #[test]
    fn blank_fields_are_excluded_and_passphrase_is_appended() {
        let without_blank = sign_fields(&[pair("a", ""), pair("b", "2")], None);
        let only_b = sign_fields(&[pair("b", "2")], None);
        assert_eq!(without_blank, only_b);
        assert_ne!(sign_fields(&[pair("b", "2")], Some("secret")), only_b);
    }

    #[test]
    fn encoding_uses_plus_for_spaces_and_uppercase_hex() {
        assert_eq!(encode("a b"), "a+b");
        assert_eq!(encode("a/b"), "a%2Fb");
        assert_eq!(encode("a@b.test"), "a%40b.test");
        assert_eq!(encode("a~b"), "a%7Eb");
    }

    #[test]
    fn checkout_fields_end_with_a_matching_signature() {
        let config = config();
        let fields = checkout_fields(
            &config,
            &request(),
            "cxpf_test",
            "https://example.test/done",
            "https://example.test/cancel",
        );
        let (name, signature) = fields.last().expect("signature is present");
        assert_eq!(name, "signature");
        let unsigned = &fields[..fields.len() - 1];
        assert_eq!(
            *signature,
            sign_fields(unsigned, config.passphrase.as_deref())
        );
        assert_eq!(
            unsigned
                .iter()
                .find(|(key, _)| key == "amount")
                .map(|(_, value)| value.as_str()),
            Some("400.00")
        );
    }

    #[test]
    fn amount_format_round_trips() {
        for minor in [0_i64, 5, 50, 99, 100, 10_000, 400_000, 123_456] {
            assert_eq!(parse_amount_minor(&format_amount_minor(minor)), Some(minor));
        }
        assert_eq!(parse_amount_minor("0.5"), Some(50));
        assert_eq!(parse_amount_minor("1"), Some(100));
        assert_eq!(parse_amount_minor("abc"), None);
        assert_eq!(parse_amount_minor("-1.00"), None);
    }

    #[test]
    fn itn_signature_uses_received_order() {
        let config = config();
        let signed = vec![
            pair("m_payment_id", "cxpf_test"),
            pair("pf_payment_id", "123456"),
            pair("payment_status", "COMPLETE"),
            pair("amount_gross", "400.00"),
            pair("merchant_id", "10000100"),
        ];
        let signature = sign_fields(&signed, config.passphrase.as_deref());
        let mut fields = signed.clone();
        fields.push(pair("signature", &signature));
        assert_eq!(
            verify_itn_signature(&fields, config.passphrase.as_deref()),
            Ok(())
        );

        let mut reordered = signed.clone();
        reordered.reverse();
        reordered.push(pair("signature", &signature));
        assert_eq!(
            verify_itn_signature(&reordered, config.passphrase.as_deref()),
            Err(ItnError::InvalidSignature)
        );
    }

    #[test]
    fn itn_rejects_tampering() {
        let config = config();
        let signed = vec![
            pair("merchant_id", "10000100"),
            pair("payment_status", "COMPLETE"),
            pair("m_payment_id", "cxpf_test"),
            pair("pf_payment_id", "123456"),
            pair("amount_gross", "400.00"),
        ];
        let signature = sign_fields(&signed, config.passphrase.as_deref());
        let mut fields = signed.clone();
        fields.push(pair("signature", &signature));
        fields[4] = pair("amount_gross", "1.00");
        assert_eq!(
            verify_itn_signature(&fields, config.passphrase.as_deref()),
            Err(ItnError::InvalidSignature)
        );
    }

    #[test]
    fn itn_requires_complete_status_and_matching_merchant() {
        let config = config();
        let fields = vec![
            pair("merchant_id", "10000100"),
            pair("payment_status", "COMPLETE"),
            pair("m_payment_id", "cxpf_test"),
            pair("pf_payment_id", "123456"),
            pair("amount_gross", "400.00"),
        ];
        let payment = validate_itn_fields(&fields, &config).expect("valid itn");
        assert_eq!(payment.amount_minor, 40_000);

        let mut pending = fields.clone();
        pending[1] = pair("payment_status", "PENDING");
        assert_eq!(
            validate_itn_fields(&pending, &config),
            Err(ItnError::NotComplete)
        );

        let mut wrong_merchant = fields.clone();
        wrong_merchant[0] = pair("merchant_id", "99999999");
        assert_eq!(
            validate_itn_fields(&wrong_merchant, &config),
            Err(ItnError::WrongMerchant)
        );
    }

    #[tokio::test]
    async fn confirm_with_payfast_requires_exact_valid() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/eng/query/validate"))
            .respond_with(ResponseTemplate::new(200).set_body_string("VALID"))
            .mount(&server)
            .await;
        let url = format!("{}/eng/query/validate", server.uri());
        assert!(confirm_with_payfast(&url, b"a=1").await);

        server.reset().await;
        Mock::given(method("POST"))
            .and(path("/eng/query/validate"))
            .respond_with(ResponseTemplate::new(200).set_body_string("INVALID"))
            .mount(&server)
            .await;
        assert!(!confirm_with_payfast(&url, b"a=1").await);
    }

    #[test]
    fn checkout_flag_requires_an_explicit_truthy_value() {
        for value in ["1", "true", "TRUE", "yes", "on", " true "] {
            assert!(parse_flag(value), "{value} should enable checkout");
        }
        for value in ["", "0", "false", "no", "off", "enabled"] {
            assert!(!parse_flag(value), "{value} should not enable checkout");
        }
    }
}
