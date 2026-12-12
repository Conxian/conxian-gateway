use conxian_core::{ConxianError, ConxianResult};
use serde_json::Value;
use tracing::debug;

/// RISC Zero STF (State Transition Function) verifier using risc0-zkvm v3.0.5.
///
/// Only the Bonsai proving service is wired. The simulated, local, and
/// Boundless paths were placeholders that returned success without verifying a
/// proof; they now fail closed until a real verifier is implemented.
pub struct Risc0StfVerifier {
    pub mode: Risc0Mode,
    pub bonsai_api_url: Option<String>,
    pub bonsai_api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Risc0Mode {
    /// Verify via Bonsai Cloud API
    Bonsai,
    /// Boundless decentralized market (not implemented)
    Boundless,
    /// Local zkVM (not implemented)
    Local,
}

impl Risc0StfVerifier {
    pub fn new(mode: Risc0Mode) -> Self {
        Self {
            mode,
            bonsai_api_url: std::env::var("BONSAI_API_URL").ok(),
            bonsai_api_key: std::env::var("BONSAI_API_KEY").ok(),
        }
    }

    /// Submit a proof request and retrieve the STF verification result.
    ///
    /// A missing credential or an unimplemented backend is an error, never a
    /// successful receipt. A provider response that is not explicitly `VALID`
    /// with a non-empty image id is returned as `verified: false`.
    pub async fn verify_state_transition(
        &self,
        chain: &str,
        pre_state_root: &str,
        post_state_root: &str,
        block_data: &Value,
    ) -> ConxianResult<Risc0VerificationReceipt> {
        match self.mode {
            Risc0Mode::Bonsai => {
                self.verify_via_bonsai(chain, pre_state_root, post_state_root, block_data)
                    .await
            }
            Risc0Mode::Boundless | Risc0Mode::Local => Err(ConxianError::VerifierUnavailable),
        }
    }

    async fn verify_via_bonsai(
        &self,
        chain: &str,
        pre_state_root: &str,
        post_state_root: &str,
        block_data: &Value,
    ) -> ConxianResult<Risc0VerificationReceipt> {
        let api_url = self
            .bonsai_api_url
            .as_deref()
            .unwrap_or("https://api.bonsai.xyz");
        let bonsai_key = self
            .bonsai_api_key
            .as_deref()
            .ok_or(ConxianError::VerifierUnavailable)?;

        let client = reqwest::Client::new();

        let body = serde_json::json!({
            "chain": chain,
            "pre_state_root": pre_state_root,
            "post_state_root": post_state_root,
            "block_data": block_data,
        });

        let resp = client
            .post(format!("{api_url}/v1/proofs/stf"))
            .header("Authorization", format!("Bearer {bonsai_key}"))
            .json(&body)
            .send()
            .await
            .map_err(|e| ConxianError::Internal(format!("Bonsai API error: {e}")))?;

        if !resp.status().is_success() {
            return Err(ConxianError::VerifierUnavailable);
        }

        let receipt: Value = resp
            .json()
            .await
            .map_err(|e| ConxianError::Internal(format!("Bonsai parse error: {e}")))?;

        debug!(chain, "Bonsai STF verification result received");

        let image_id = receipt
            .get("image_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let verified =
            receipt.get("status").and_then(|s| s.as_str()) == Some("VALID") && !image_id.is_empty();

        Ok(Risc0VerificationReceipt {
            verified,
            mode: "bonsai".to_string(),
            journal: receipt.get("journal").cloned().unwrap_or_default(),
            image_id,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Risc0VerificationReceipt {
    pub verified: bool,
    pub mode: String,
    pub journal: Value,
    pub image_id: String,
}

impl Risc0VerificationReceipt {
    pub fn is_valid(&self) -> bool {
        self.verified && !self.image_id.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verifier(mode: Risc0Mode) -> Risc0StfVerifier {
        Risc0StfVerifier {
            mode,
            bonsai_api_url: None,
            bonsai_api_key: None,
        }
    }

    #[test]
    fn test_receipt_validation() {
        let valid = Risc0VerificationReceipt {
            verified: true,
            mode: "bonsai".into(),
            journal: Default::default(),
            image_id: "img-123".into(),
        };
        assert!(valid.is_valid());

        let invalid = Risc0VerificationReceipt {
            verified: false,
            mode: "bonsai".into(),
            journal: Default::default(),
            image_id: "img-123".into(),
        };
        assert!(!invalid.is_valid());

        let no_image = Risc0VerificationReceipt {
            verified: true,
            mode: "bonsai".into(),
            journal: Default::default(),
            image_id: "".into(),
        };
        assert!(!no_image.is_valid());
    }

    #[test]
    fn test_mode_equality() {
        assert_eq!(Risc0Mode::Bonsai, Risc0Mode::Bonsai);
        assert_ne!(Risc0Mode::Bonsai, Risc0Mode::Local);
    }

    #[tokio::test]
    async fn unimplemented_modes_fail_closed() {
        let block = serde_json::json!({});
        for mode in [Risc0Mode::Boundless, Risc0Mode::Local] {
            let error = verifier(mode)
                .verify_state_transition("bitcoin", "pre", "post", &block)
                .await
                .unwrap_err();
            assert!(matches!(error, ConxianError::VerifierUnavailable));
        }
    }

    #[tokio::test]
    async fn bonsai_without_credentials_fails_closed() {
        let block = serde_json::json!({});
        let error = verifier(Risc0Mode::Bonsai)
            .verify_state_transition("bitcoin", "pre", "post", &block)
            .await
            .unwrap_err();
        assert!(matches!(error, ConxianError::VerifierUnavailable));
    }
}
