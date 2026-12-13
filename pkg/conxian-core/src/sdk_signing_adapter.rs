//! SDK Signing Adapter (Session 57)
//!
//! Wires conxius-enclave-sdk signing primitives into the Gateway's
//! ConxianResult error domain.
//!
//! ## Usage
//! - `SdkMuSig2Signer` — full MuSig2 aggregation, API-compatible with
//!   [`crate::musig2::MuSig2Orchestrator`]
//! - `SdkBip322Verifier` — BIP-322 attestation primitive (thin wrapper;
//!   full `verify_for_network` requires bitcoin 0.33+ crate upgrade)
//!
//! ## Crate Version Note
//! The SDK transitively depends on bitcoin 0.33+ while the gateway
//! uses bitcoin 0.32.x. Full BIP-322 verification through the SDK
//! requires a gateway bitcoin crate upgrade (tracked in #318).

/// Adapter for SDK MuSig2 signing operations.
///
/// Wraps [`lib_conxian_core::sdk::signing::musig2_signing::MuSig2Signer`]
/// into the Gateway's ConxianResult error type.
pub struct SdkMuSig2Signer {
    inner: lib_conxian_core::sdk::signing::musig2_signing::MuSig2Signer,
}

impl SdkMuSig2Signer {
    pub fn new() -> Self {
        Self {
            inner: lib_conxian_core::sdk::signing::musig2_signing::MuSig2Signer::new(),
        }
    }

    /// Access the raw SDK signer for advanced use.
    pub fn inner(&self) -> &lib_conxian_core::sdk::signing::musig2_signing::MuSig2Signer {
        &self.inner
    }

    /// Aggregate BIP-327 partial signatures through the SDK signer.
    ///
    /// `participant_pubkeys` must be in the same order the partial signatures
    /// were produced. The SDK rebuilds the key-aggregation context from those
    /// keys and returns the final 64-byte BIP-340 signature.
    pub fn aggregate(
        &self,
        participant_pubkeys: &[String],
        partial_sigs: &[crate::musig2::MuSig2PartialSignature],
        message_hash: [u8; 32],
    ) -> crate::ConxianResult<String> {
        let keys: Vec<secp256k1_sdk::PublicKey> = participant_pubkeys
            .iter()
            .map(|hex_key| {
                let bytes = hex::decode(hex_key).map_err(|_| {
                    crate::ConxianError::Api(format!(
                        "participant pubkey is not valid hex: {hex_key}"
                    ))
                })?;
                secp256k1_sdk::PublicKey::from_slice(&bytes).map_err(|_| {
                    crate::ConxianError::Api(format!(
                        "participant pubkey is not a valid secp256k1 point: {hex_key}"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let session = self
            .inner
            .new_session(&keys)
            .map_err(|e| crate::ConxianError::Api(format!("SDK MuSig2 session failed: {e}")))?;

        let mut pub_nonces = Vec::with_capacity(partial_sigs.len());
        let mut partials = Vec::with_capacity(partial_sigs.len());
        for sig in partial_sigs {
            let nonce_bytes = hex::decode(&sig.nonce).map_err(|_| {
                crate::ConxianError::Api("partial signature nonce is not valid hex".to_string())
            })?;
            pub_nonces.push(musig2::PubNonce::from_bytes(&nonce_bytes).map_err(|_| {
                crate::ConxianError::Api(
                    "partial signature nonce is not a valid MuSig2 public nonce".to_string(),
                )
            })?);

            let sig_bytes = hex::decode(&sig.partial_signature).map_err(|_| {
                crate::ConxianError::Api("partial signature is not valid hex".to_string())
            })?;
            partials.push(
                musig2::PartialSignature::from_slice(&sig_bytes).map_err(|_| {
                    crate::ConxianError::Api(
                        "partial signature is not a valid MuSig2 scalar".to_string(),
                    )
                })?,
            );
        }

        let signature = self
            .inner
            .aggregate(&session, pub_nonces, partials, message_hash)
            .map_err(|e| crate::ConxianError::Api(format!("SDK MuSig2 aggregation failed: {e}")))?;

        Ok(hex::encode(signature))
    }
}

impl Default for SdkMuSig2Signer {
    fn default() -> Self {
        Self::new()
    }
}

/// Adapter for SDK BIP-322 attestation verification.
///
/// Wraps [`lib_conxian_core::sdk::signing::bip322_signing::Bip322AttestationSigner`].
/// Full verification requires gateway bitcoin crate upgrade to 0.33+.
pub struct SdkBip322Verifier {
    inner: lib_conxian_core::sdk::signing::bip322_signing::Bip322AttestationSigner,
}

impl SdkBip322Verifier {
    pub fn new() -> Self {
        Self {
            inner: lib_conxian_core::sdk::signing::bip322_signing::Bip322AttestationSigner::new(),
        }
    }

    /// Access the raw SDK verifier for advanced use.
    pub fn inner(
        &self,
    ) -> &lib_conxian_core::sdk::signing::bip322_signing::Bip322AttestationSigner {
        &self.inner
    }
}

impl Default for SdkBip322Verifier {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test: SDK MuSig2 signer is constructable from gateway.
    #[test]
    fn sdk_musig2_signer_constructable() {
        let signer = SdkMuSig2Signer::new();
        let _inner = signer.inner();
    }

    /// Smoke test: SDK BIP-322 verifier is constructable from gateway.
    #[test]
    fn sdk_bip322_verifier_constructable() {
        let verifier = SdkBip322Verifier::new();
        let _inner = verifier.inner();
    }

    /// The gateway adapter must aggregate through the SDK signer, not a local
    /// reimplementation. This is a real two-party BIP-327 round trip.
    #[test]
    fn sdk_musig2_aggregate_round_trip() {
        use musig2::{sign_partial, KeyAggContext, SecNonce};

        let seckeys = [
            musig2::secp::Scalar::from_slice(&[0x11u8; 32]).unwrap(),
            musig2::secp::Scalar::from_slice(&[0x22u8; 32]).unwrap(),
        ];
        let points: Vec<musig2::secp::Point> =
            seckeys.iter().map(|sk| sk.base_point_mul()).collect();
        let pubkey_hexes: Vec<String> = points.iter().map(|p| hex::encode(p.serialize())).collect();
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

        let mut partial_sigs = Vec::new();
        for (i, sk) in seckeys.iter().enumerate() {
            let partial: musig2::PartialSignature = sign_partial(
                &key_agg_ctx,
                *sk,
                sec_nonces[i].clone(),
                &aggregated_nonce,
                message,
            )
            .unwrap();
            partial_sigs.push(crate::musig2::MuSig2PartialSignature {
                participant_pubkey: pubkey_hexes[i].clone(),
                partial_signature: hex::encode(partial.serialize()),
                nonce: hex::encode(pub_nonces[i].serialize()),
            });
        }

        let signature = SdkMuSig2Signer::new()
            .aggregate(&pubkey_hexes, &partial_sigs, message)
            .unwrap();
        assert_eq!(signature.len(), 128);

        let sig =
            bitcoin::secp256k1::schnorr::Signature::from_slice(&hex::decode(&signature).unwrap())
                .unwrap();
        let aggregated_bytes = aggregated_point.serialize();
        let xonly = bitcoin::secp256k1::XOnlyPublicKey::from_slice(&aggregated_bytes[1..]).unwrap();
        bitcoin::secp256k1::Secp256k1::verification_only()
            .verify_schnorr(
                &sig,
                &bitcoin::secp256k1::Message::from_digest(message),
                &xonly,
            )
            .unwrap();
    }
}
