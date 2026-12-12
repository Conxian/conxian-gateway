use crate::bitcoin::rpc::BitcoinRpc;
use async_trait::async_trait;
use conxian_core::{ChainAdapter, ConxianError, ConxianResult};
use serde_json::Value;
use std::sync::Arc;
use tracing::{debug, warn};

/// Protocol Adapter for Liquid Network (Pilot Lane - CON-710)
pub struct LiquidAdapter {
    pub rpc: Arc<dyn BitcoinRpc>,
    pub network: String,
}

impl LiquidAdapter {
    pub fn new(rpc: Arc<dyn BitcoinRpc>, network: String) -> Self {
        Self { rpc, network }
    }
}

#[async_trait]
impl ChainAdapter for LiquidAdapter {
    async fn get_latest_height(&self) -> ConxianResult<u64> {
        debug!("Fetching latest height for Liquid");
        self.rpc.get_block_count().await
    }

    async fn get_chain_identity(&self) -> String {
        format!("liquid:{}", self.network)
    }

    async fn prepare_unsigned_transaction(&self, _tx_details: Value) -> ConxianResult<Value> {
        warn!(
            chain = "liquid",
            network = %self.network,
            "Liquid unsigned transaction preparation is disabled until a PSET builder and confidential-UTXO selector are wired"
        );
        Err(ConxianError::Api(
            "Liquid unsigned transaction preparation requires a PSET builder".to_string(),
        ))
    }

    async fn verify_state_proof(&self, _proof_metadata: Value) -> ConxianResult<bool> {
        warn!(
            chain = "liquid",
            network = %self.network,
            "Liquid state-proof verification is disabled until a trusted Elements/parent-chain proof backend is wired"
        );
        // Caller-supplied metadata is not a cryptographic proof or a trusted
        // chain observation, so production verification remains fail-closed.
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitcoin::rpc::BitcoinRpc;
    use async_trait::async_trait;
    use conxian_core::BlockInfo;
    use serde_json::json;

    struct TestRpc {
        height: u64,
    }

    #[async_trait]
    impl BitcoinRpc for TestRpc {
        async fn get_block_count(&self) -> ConxianResult<u64> {
            Ok(self.height)
        }

        async fn get_block_info(&self, _height: u64) -> ConxianResult<BlockInfo> {
            Ok(BlockInfo {
                hash: String::new(),
                height: 0,
                timestamp: 0,
            })
        }

        async fn get_network_info(&self) -> ConxianResult<String> {
            Ok("elementsregtest".to_string())
        }
    }

    #[tokio::test]
    async fn arbitrary_state_proof_metadata_is_rejected_fail_closed() {
        let adapter = LiquidAdapter::new(
            Arc::new(TestRpc { height: 100 }),
            "elementsregtest".to_string(),
        );

        for metadata in [json!({}), json!({"verified": true, "claim": "accepted"})] {
            assert!(!adapter.verify_state_proof(metadata).await.unwrap());
        }
    }

    #[tokio::test]
    async fn liquid_adapter_get_latest_height_and_identity() {
        let adapter =
            LiquidAdapter::new(Arc::new(TestRpc { height: 12345 }), "mainnet".to_string());
        assert_eq!(adapter.get_latest_height().await.unwrap(), 12345);
        assert_eq!(adapter.get_chain_identity().await, "liquid:mainnet");
    }

    #[tokio::test]
    async fn liquid_adapter_prepare_fails_closed() {
        let adapter = LiquidAdapter::new(Arc::new(TestRpc { height: 0 }), "testnet".to_string());
        let err = adapter
            .prepare_unsigned_transaction(json!({"amount": 5000}))
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConxianError::Api(_)),
            "expected Api error, got {err:?}"
        );
    }
}
