//! L402 (Lightning-native HTTP 402) credential support: macaroon V2 minting,
//! serialization, and stateless verification.
//!
//! L402 (<https://github.com/lightninglabs/L402>) is the Lightning-native
//! standard. The server answers with
//! `WWW-Authenticate: L402 macaroon="<base64>", invoice="<bolt11>"`; the client
//! pays the invoice and returns `Authorization: L402 <base64>:<hex-preimage>`.
//!
//! The macaroon is a bearer credential signed by a server root key, and the
//! preimage proves payment: `sha256(preimage) == payment_hash`, where the
//! payment hash is committed in the macaroon identifier. Verification needs no
//! server-side state — the signature and the preimage are sufficient.
//!
//! This is the Lightning lane. The stablecoin x402 v2 lane is separate
//! (`conxian_market` ADR-002); the gateway's Lightning path is L402 (#976).

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

const MACAROON_V2: u8 = 0x02;
const FIELD_LOCATION: u64 = 1;
const FIELD_IDENTIFIER: u64 = 2;
const FIELD_VID: u64 = 4;
const FIELD_SIGNATURE: u64 = 6;
const FIELD_EOS: u64 = 0;

const KEY_GENERATOR: &[u8] = b"macaroons-key-generator";
const SIGNATURE_LEN: usize = 32;

/// Errors from macaroon and L402 verification. Every variant is fail-closed:
/// the caller must deny access on any `Err`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum L402Error {
    Malformed(&'static str),
    InvalidSignature,
    InvalidIdentifier(&'static str),
    InvalidPreimage,
    PreimageMismatch,
    MissingCaveat(&'static str),
    CaveatMismatch(&'static str),
    Expired { expiry: u64, now: u64 },
}

impl std::fmt::Display for L402Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(detail) => write!(f, "malformed L402 credential: {detail}"),
            Self::InvalidSignature => write!(f, "macaroon signature does not verify"),
            Self::InvalidIdentifier(detail) => write!(f, "invalid macaroon identifier: {detail}"),
            Self::InvalidPreimage => write!(f, "preimage is not valid hex"),
            Self::PreimageMismatch => {
                write!(f, "preimage does not hash to the committed payment hash")
            }
            Self::MissingCaveat(name) => write!(f, "macaroon is missing the {name} caveat"),
            Self::CaveatMismatch(name) => {
                write!(f, "macaroon {name} caveat does not match the request")
            }
            Self::Expired { expiry, now } => write!(f, "macaroon expired at {expiry} (now {now})"),
        }
    }
}

impl std::error::Error for L402Error {}

fn hmac(key: &[u8], msg: &[u8]) -> [u8; SIGNATURE_LEN] {
    let mut mac =
        <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(msg);
    let out = mac.finalize().into_bytes();
    let mut sig = [0u8; SIGNATURE_LEN];
    sig.copy_from_slice(&out);
    sig
}

fn derived_key(root_key: &[u8]) -> [u8; SIGNATURE_LEN] {
    hmac(KEY_GENERATOR, root_key)
}

fn initial_signature(root_key: &[u8], identifier: &[u8]) -> [u8; SIGNATURE_LEN] {
    hmac(&derived_key(root_key), identifier)
}

fn append_uvarint(buf: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            buf.push(byte);
            return;
        }
        buf.push(byte | 0x80);
    }
}

fn append_packet(buf: &mut Vec<u8>, field_type: u64, data: &[u8]) {
    append_uvarint(buf, field_type);
    if field_type == FIELD_EOS {
        return;
    }
    append_uvarint(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

/// A first-party-only macaroon V2. Third-party caveats are not minted by the
/// gateway; a credential carrying one fails deserialization and is denied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macaroon {
    pub location: Option<String>,
    pub identifier: Vec<u8>,
    pub caveats: Vec<Vec<u8>>,
    pub signature: [u8; SIGNATURE_LEN],
}

impl Macaroon {
    /// Mint a macaroon bound to `identifier` with the given first-party caveats.
    pub fn mint(root_key: &[u8], location: &str, identifier: &[u8], caveats: &[&str]) -> Self {
        let caveats: Vec<Vec<u8>> = caveats.iter().map(|c| c.as_bytes().to_vec()).collect();
        let mut signature = initial_signature(root_key, identifier);
        for caveat in &caveats {
            signature = hmac(&signature, caveat);
        }
        Self {
            location: Some(location.to_string()),
            identifier: identifier.to_vec(),
            caveats,
            signature,
        }
    }

    /// Recompute the signature chain and compare it in constant time.
    pub fn verify(&self, root_key: &[u8]) -> Result<(), L402Error> {
        let mut signature = initial_signature(root_key, &self.identifier);
        for caveat in &self.caveats {
            signature = hmac(&signature, caveat);
        }
        if signature.ct_eq(&self.signature).into() {
            Ok(())
        } else {
            Err(L402Error::InvalidSignature)
        }
    }

    /// Serialize to the macaroon V2 binary format, base64url (no padding).
    pub fn serialize(&self) -> String {
        let mut buf = Vec::new();
        buf.push(MACAROON_V2);
        if let Some(location) = &self.location {
            append_packet(&mut buf, FIELD_LOCATION, location.as_bytes());
            append_packet(&mut buf, FIELD_IDENTIFIER, &self.identifier);
        }
        append_packet(&mut buf, FIELD_EOS, &[]);
        for caveat in &self.caveats {
            append_packet(&mut buf, FIELD_IDENTIFIER, caveat);
            append_packet(&mut buf, FIELD_EOS, &[]);
        }
        append_packet(&mut buf, FIELD_EOS, &[]);
        append_packet(&mut buf, FIELD_SIGNATURE, &self.signature);
        URL_SAFE_NO_PAD.encode(&buf)
    }

    /// Deserialize a macaroon V2 binary from base64url (padding optional).
    pub fn deserialize(encoded: &str) -> Result<Self, L402Error> {
        let raw = URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .or_else(|_| URL_SAFE_NO_PAD.decode(pad_b64(encoded.trim())))
            .map_err(|_| L402Error::Malformed("base64"))?;
        if raw.first() != Some(&MACAROON_V2) {
            return Err(L402Error::Malformed("version"));
        }

        let mut index = 1;

        // Header section: optional location, then identifier, then EOS.
        let mut location = None;
        let mut identifier = None;
        loop {
            let (field_type, data, next) = parse_packet(&raw, index)?;
            index = next;
            match field_type {
                FIELD_EOS => break,
                FIELD_LOCATION => {
                    location = Some(
                        String::from_utf8(data).map_err(|_| L402Error::Malformed("location"))?,
                    )
                }
                FIELD_IDENTIFIER => identifier = Some(data),
                _ => return Err(L402Error::Malformed("header field")),
            }
        }
        let identifier = identifier.ok_or(L402Error::Malformed("missing identifier"))?;

        // Caveat sections, each terminated by EOS; an empty section ends them.
        let mut caveats = Vec::new();
        loop {
            let mut caveat_id = None;
            let mut saw_packet = false;
            loop {
                let (field_type, data, next) = parse_packet(&raw, index)?;
                index = next;
                match field_type {
                    FIELD_EOS => break,
                    FIELD_IDENTIFIER => {
                        caveat_id = Some(data);
                        saw_packet = true;
                    }
                    FIELD_LOCATION => saw_packet = true,
                    FIELD_VID => {
                        return Err(L402Error::Malformed("third-party caveat not supported"));
                    }
                    _ => return Err(L402Error::Malformed("caveat field")),
                }
            }
            if !saw_packet {
                break;
            }
            caveats.push(caveat_id.ok_or(L402Error::Malformed("caveat missing identifier"))?);
        }

        let (field_type, signature, _) = parse_packet(&raw, index)?;
        if field_type != FIELD_SIGNATURE || signature.len() != SIGNATURE_LEN {
            return Err(L402Error::Malformed("signature"));
        }
        let mut sig = [0u8; SIGNATURE_LEN];
        sig.copy_from_slice(&signature);

        Ok(Self {
            location,
            identifier,
            caveats,
            signature: sig,
        })
    }
}

fn pad_b64(s: &str) -> &str {
    // URL_SAFE_NO_PAD rejects '='; callers may pass a padded string.
    s.trim_end_matches('=')
}

fn parse_packet(raw: &[u8], start: usize) -> Result<(u64, Vec<u8>, usize), L402Error> {
    let (field_type, mut index) = decode_uvarint(raw, start)?;
    if field_type == FIELD_EOS {
        return Ok((FIELD_EOS, Vec::new(), index));
    }
    let (len, next) = decode_uvarint(raw, index)?;
    index = next;
    let len = usize::try_from(len).map_err(|_| L402Error::Malformed("length"))?;
    let end = index
        .checked_add(len)
        .filter(|end| *end <= raw.len())
        .ok_or(L402Error::Malformed("truncated packet"))?;
    Ok((field_type, raw[index..end].to_vec(), end))
}

fn decode_uvarint(raw: &[u8], start: usize) -> Result<(u64, usize), L402Error> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    let mut index = start;
    loop {
        let byte = *raw.get(index).ok_or(L402Error::Malformed("uvarint"))?;
        index += 1;
        if shift >= 64 {
            return Err(L402Error::Malformed("uvarint overflow"));
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok((value, index));
        }
        shift += 7;
    }
}

/// The L402 macaroon identifier: `version|payment_hash|token_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L402Identifier {
    pub version: String,
    pub payment_hash: String,
    pub token_id: String,
}

impl L402Identifier {
    pub fn new(payment_hash: &str, token_id: &str) -> Self {
        Self {
            version: "v1".to_string(),
            payment_hash: payment_hash.to_ascii_lowercase(),
            token_id: token_id.to_string(),
        }
    }

    pub fn format(&self) -> String {
        format!("{}|{}|{}", self.version, self.payment_hash, self.token_id)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, L402Error> {
        let text = std::str::from_utf8(bytes).map_err(|_| L402Error::InvalidIdentifier("utf8"))?;
        let parts: Vec<&str> = text.split('|').collect();
        if parts.len() != 3 {
            return Err(L402Error::InvalidIdentifier("field count"));
        }
        if parts[0] != "v1" {
            return Err(L402Error::InvalidIdentifier("version"));
        }
        if !is_hex_payment_hash(parts[1]) {
            return Err(L402Error::InvalidIdentifier("payment_hash"));
        }
        Ok(Self {
            version: parts[0].to_string(),
            payment_hash: parts[1].to_ascii_lowercase(),
            token_id: parts[2].to_string(),
        })
    }
}

/// A Lightning payment hash is a 32-byte SHA-256 digest, rendered as 64 hex
/// characters. Simulated invoices use non-hash sentinel values and must not be
/// minted into a macaroon that could never verify statelessly.
pub fn is_hex_payment_hash(payment_hash: &str) -> bool {
    payment_hash.len() == 64 && payment_hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse `Authorization: L402 <base64-macaroon>:<hex-preimage>`.
pub fn parse_authorization(value: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("L402") {
        return None;
    }
    let (macaroon, preimage) = rest.split_once(':')?;
    let macaroon = macaroon.trim();
    let preimage = preimage.trim();
    if macaroon.is_empty() || preimage.is_empty() {
        return None;
    }
    Some((macaroon, preimage))
}

/// Stateless L402 verification: signature, identifier, preimage, and the
/// `resource`/`expiry` caveats. Returns the committed payment hash so the
/// caller can apply a single-use replay guard.
pub fn verify_l402(
    root_key: &[u8],
    macaroon_b64: &str,
    preimage_hex: &str,
    resource: &str,
    now: u64,
) -> Result<String, L402Error> {
    let macaroon = Macaroon::deserialize(macaroon_b64)?;
    macaroon.verify(root_key)?;
    let identifier = L402Identifier::parse(&macaroon.identifier)?;

    let preimage = hex::decode(preimage_hex.trim()).map_err(|_| L402Error::InvalidPreimage)?;
    let digest = Sha256::digest(&preimage);
    if hex::encode(digest) != identifier.payment_hash {
        return Err(L402Error::PreimageMismatch);
    }

    let mut saw_resource = false;
    let mut saw_expiry = false;
    for caveat in &macaroon.caveats {
        let caveat =
            std::str::from_utf8(caveat).map_err(|_| L402Error::Malformed("caveat utf8"))?;
        if let Some(value) = caveat.strip_prefix("resource=") {
            if value != resource {
                return Err(L402Error::CaveatMismatch("resource"));
            }
            saw_resource = true;
        } else if let Some(value) = caveat.strip_prefix("expiry=") {
            let expiry: u64 = value.parse().map_err(|_| L402Error::Malformed("expiry"))?;
            if expiry < now {
                return Err(L402Error::Expired { expiry, now });
            }
            saw_expiry = true;
        }
    }
    if !saw_resource {
        return Err(L402Error::MissingCaveat("resource"));
    }
    if !saw_expiry {
        return Err(L402Error::MissingCaveat("expiry"));
    }

    Ok(identifier.payment_hash)
}

static ROOT_KEY: OnceLock<[u8; SIGNATURE_LEN]> = OnceLock::new();

/// The gateway L402 root key. Read from `L402_ROOT_KEY` (64 hex characters) so
/// macaroons stay valid across restarts; otherwise an ephemeral per-process key
/// is generated and a warning is logged.
pub fn root_key() -> &'static [u8; SIGNATURE_LEN] {
    ROOT_KEY.get_or_init(|| {
        if let Ok(raw) = std::env::var("L402_ROOT_KEY") {
            if let Ok(bytes) = hex::decode(raw.trim()) {
                if bytes.len() == SIGNATURE_LEN {
                    let mut key = [0u8; SIGNATURE_LEN];
                    key.copy_from_slice(&bytes);
                    return key;
                }
            }
            tracing::warn!(
                "L402_ROOT_KEY is set but is not 64 hex characters; \
                 generating an ephemeral key (macaroons will not survive restart)"
            );
        } else {
            tracing::warn!(
                "L402_ROOT_KEY is unset; L402 macaroons are valid for this \
                 process lifetime only"
            );
        }
        // uuid v4 draws from the OS CSPRNG; two UUIDs give 32 random bytes.
        let mut key = [0u8; SIGNATURE_LEN];
        key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key
    })
}

/// Mint a real L402 macaroon bound to a settled-able invoice, or `None` when the
/// payment hash is not a real SHA-256 digest (simulated backend) and a stateless
/// credential could never verify.
pub fn mint_for_invoice(payment_hash: &str, resource: &str, expiry: u64) -> Option<String> {
    if !is_hex_payment_hash(payment_hash) {
        return None;
    }
    let token_id = &uuid::Uuid::new_v4().simple().to_string()[..16];
    let identifier = L402Identifier::new(payment_hash, token_id);
    let resource_caveat = format!("resource={resource}");
    let expiry_caveat = format!("expiry={expiry}");
    let macaroon = Macaroon::mint(
        root_key(),
        "conxian-gateway",
        identifier.format().as_bytes(),
        &[&resource_caveat, &expiry_caveat],
    );
    Some(macaroon.serialize())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &[u8] = b"0123456789abcdef0123456789abcdef";

    // Reference vector produced by pymacaroons 0.13.0 (macaroon V2), proving the
    // wire format matches the reference implementation.
    const REFERENCE: &str = "AgEHZ2F0ZXdheQIQdjF8YWFiYmNjZGR8dG9rMQACF3Jlc291cmNlPS9hcGkvdjEvc2V0dGxlAAIRZXhwaXJ5PTk5OTk5OTk5OTkAAAYgMHy6_J_JNpy1g5eJBieDJUWy4F1rf9Yv9D_7RI6rCE8";

    #[test]
    fn mint_matches_reference_implementation() {
        let mac = Macaroon::mint(
            ROOT,
            "gateway",
            b"v1|aabbccdd|tok1",
            &["resource=/api/v1/settle", "expiry=9999999999"],
        );
        assert_eq!(mac.serialize(), REFERENCE);
    }

    #[test]
    fn deserialize_and_verify_reference() {
        let mac = Macaroon::deserialize(REFERENCE).expect("deserialize");
        assert_eq!(mac.location.as_deref(), Some("gateway"));
        assert_eq!(mac.identifier, b"v1|aabbccdd|tok1");
        assert_eq!(mac.caveats.len(), 2);
        mac.verify(ROOT).expect("valid signature");
        assert_eq!(mac.serialize(), REFERENCE);
    }

    #[test]
    fn tampered_caveat_fails_verification() {
        let mut mac = Macaroon::deserialize(REFERENCE).unwrap();
        mac.caveats[0] = b"resource=/api/v1/other".to_vec();
        assert_eq!(mac.verify(ROOT), Err(L402Error::InvalidSignature));
    }

    #[test]
    fn wrong_root_key_fails_verification() {
        let mac = Macaroon::deserialize(REFERENCE).unwrap();
        assert_eq!(
            mac.verify(b"ffffffffffffffffffffffffffffffff"),
            Err(L402Error::InvalidSignature)
        );
    }

    #[test]
    fn parse_authorization_accepts_standard_header() {
        let (mac, pre) = parse_authorization("L402 abc.def:0011ff").expect("parse");
        assert_eq!(mac, "abc.def");
        assert_eq!(pre, "0011ff");
        assert!(parse_authorization("Bearer xyz").is_none());
        assert!(parse_authorization("L402 nocolon").is_none());
    }

    #[test]
    fn full_l402_round_trip_verifies_preimage_and_caveats() {
        let preimage = [0x42u8; 32];
        let payment_hash = hex::encode(Sha256::digest(preimage));
        let identifier = L402Identifier::new(&payment_hash, "tok1");
        let mac = Macaroon::mint(
            ROOT,
            "conxian-gateway",
            identifier.format().as_bytes(),
            &["resource=/api/v1/settle", "expiry=2000000000"],
        );
        let encoded = mac.serialize();

        let hash = verify_l402(
            ROOT,
            &encoded,
            &hex::encode(preimage),
            "/api/v1/settle",
            1_000,
        )
        .expect("valid credential");
        assert_eq!(hash, payment_hash);

        // Wrong preimage.
        assert_eq!(
            verify_l402(
                ROOT,
                &encoded,
                &hex::encode([0u8; 32]),
                "/api/v1/settle",
                1_000
            ),
            Err(L402Error::PreimageMismatch)
        );
        // Wrong resource.
        assert_eq!(
            verify_l402(
                ROOT,
                &encoded,
                &hex::encode(preimage),
                "/api/v1/other",
                1_000
            ),
            Err(L402Error::CaveatMismatch("resource"))
        );
        // Expired.
        assert_eq!(
            verify_l402(
                ROOT,
                &encoded,
                &hex::encode(preimage),
                "/api/v1/settle",
                2_000_000_001
            ),
            Err(L402Error::Expired {
                expiry: 2_000_000_000,
                now: 2_000_000_001
            })
        );
    }

    #[test]
    fn identifier_rejects_non_hash_payment_hash() {
        assert!(L402Identifier::parse(b"v1|sim-hash-1000|tok").is_err());
        assert!(L402Identifier::parse(b"v2|aabb|tok").is_err());
        assert!(L402Identifier::parse(b"v1|aabb|tok").is_err());
    }

    #[test]
    fn mint_for_invoice_skips_simulated_hash() {
        assert!(mint_for_invoice("sim-hash-1000", "/api/v1/settle", 1).is_none());
        let hash = "a".repeat(64);
        let encoded = mint_for_invoice(&hash, "/api/v1/settle", 1_000).expect("minted");
        let mac = Macaroon::deserialize(&encoded).expect("deserialize");
        mac.verify(root_key()).expect("verifies under process key");
    }
}
