//! Read-only account-chain JSON-RPC adapters (EVM and Solana).
//!
//! These adapters observe the latest height/slot only. Transaction preparation
//! and state-proof verification fail closed: the gateway is not a signer and
//! has no light client for these chains.

use async_trait::async_trait;
use conxian_core::{ChainAdapter, ConxianError, ConxianResult};
use serde_json::{json, Value};
use std::time::Duration;

const RPC_TIMEOUT: Duration = Duration::from_secs(20);

struct JsonRpcClient {
    chain_id: String,
    url: String,
    http: reqwest::Client,
}

impl JsonRpcClient {
    fn new(chain_id: &str, url: &str) -> ConxianResult<Self> {
        let chain_id = chain_id.trim();
        let url = url.trim();
        if chain_id.is_empty() {
            return Err(ConxianError::Api(
                "account RPC chain id is empty".to_string(),
            ));
        }
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(ConxianError::Api(format!(
                "account RPC URL for {chain_id} must be http(s)"
            )));
        }
        let http = reqwest::Client::builder()
            .timeout(RPC_TIMEOUT)
            .build()
            .map_err(|error| {
                ConxianError::Api(format!("account RPC client init failed: {error}"))
            })?;
        Ok(Self {
            chain_id: chain_id.to_string(),
            url: url.to_string(),
            http,
        })
    }

    async fn call(&self, method: &str, params: Value) -> ConxianResult<Value> {
        let response = self
            .http
            .post(&self.url)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|error| {
                ConxianError::Api(format!(
                    "{} {method} request failed: {error}",
                    self.chain_id
                ))
            })?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|error| {
            ConxianError::Api(format!(
                "{} {method} returned invalid JSON: {error}",
                self.chain_id
            ))
        })?;
        if !status.is_success() {
            return Err(ConxianError::Api(format!(
                "{} {method} returned HTTP {status}",
                self.chain_id
            )));
        }
        if let Some(error) = body.get("error").filter(|value| !value.is_null()) {
            return Err(ConxianError::Api(format!(
                "{} {method} error: {error}",
                self.chain_id
            )));
        }
        body.get("result").cloned().ok_or_else(|| {
            ConxianError::Api(format!("{} {method} response has no result", self.chain_id))
        })
    }
}

/// Read-only EVM JSON-RPC adapter. `get_latest_height` reads `eth_blockNumber`.
pub struct EvmRpcAdapter {
    client: JsonRpcClient,
}

impl EvmRpcAdapter {
    pub fn new(chain_id: impl Into<String>, rpc_url: impl Into<String>) -> ConxianResult<Self> {
        Ok(Self {
            client: JsonRpcClient::new(&chain_id.into(), &rpc_url.into())?,
        })
    }
}

#[async_trait]
impl ChainAdapter for EvmRpcAdapter {
    async fn get_latest_height(&self) -> ConxianResult<u64> {
        let result = self.client.call("eth_blockNumber", json!([])).await?;
        let raw = result.as_str().ok_or_else(|| {
            ConxianError::Api(format!(
                "{} eth_blockNumber was not a string",
                self.client.chain_id
            ))
        })?;
        let hex = raw.trim();
        let hex = hex
            .strip_prefix("0x")
            .or_else(|| hex.strip_prefix("0X"))
            .unwrap_or(hex);
        if hex.is_empty() {
            return Err(ConxianError::Api(format!(
                "{} eth_blockNumber was empty",
                self.client.chain_id
            )));
        }
        u64::from_str_radix(hex, 16).map_err(|error| {
            ConxianError::Api(format!(
                "{} eth_blockNumber is not hex: {error}",
                self.client.chain_id
            ))
        })
    }

    async fn get_chain_identity(&self) -> String {
        format!("{}:evm", self.client.chain_id)
    }

    async fn prepare_unsigned_transaction(&self, _tx_details: Value) -> ConxianResult<Value> {
        Err(ConxianError::Api(format!(
            "{} is read-only: unsigned EVM transaction preparation is not supported",
            self.client.chain_id
        )))
    }

    async fn verify_state_proof(&self, _proof_metadata: Value) -> ConxianResult<bool> {
        Ok(false)
    }
}

/// Read-only Solana JSON-RPC adapter. `get_latest_height` reads `getSlot`.
pub struct SolanaRpcAdapter {
    client: JsonRpcClient,
}

impl SolanaRpcAdapter {
    pub fn new(chain_id: impl Into<String>, rpc_url: impl Into<String>) -> ConxianResult<Self> {
        Ok(Self {
            client: JsonRpcClient::new(&chain_id.into(), &rpc_url.into())?,
        })
    }
}

#[async_trait]
impl ChainAdapter for SolanaRpcAdapter {
    async fn get_latest_height(&self) -> ConxianResult<u64> {
        let result = self.client.call("getSlot", json!([])).await?;
        result.as_u64().ok_or_else(|| {
            ConxianError::Api(format!(
                "{} getSlot was not an integer",
                self.client.chain_id
            ))
        })
    }

    async fn get_chain_identity(&self) -> String {
        format!("{}:svm", self.client.chain_id)
    }

    async fn prepare_unsigned_transaction(&self, _tx_details: Value) -> ConxianResult<Value> {
        Err(ConxianError::Api(format!(
            "{} is read-only: unsigned Solana transaction preparation is not supported",
            self.client.chain_id
        )))
    }

    async fn verify_state_proof(&self, _proof_metadata: Value) -> ConxianResult<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn rpc_server(responses: Vec<&'static str>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for body in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0u8; 8192];
                let _ = socket.read(&mut request).await.unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn evm_reads_the_latest_block_height() {
        let (url, server) = rpc_server(vec![r#"{"jsonrpc":"2.0","id":1,"result":"0x10"}"#]).await;
        let adapter = EvmRpcAdapter::new("ethereum", url).unwrap();
        assert_eq!(adapter.get_latest_height().await.unwrap(), 16);
        assert_eq!(adapter.get_chain_identity().await, "ethereum:evm");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn evm_rejects_a_non_hex_height() {
        let (url, server) =
            rpc_server(vec![r#"{"jsonrpc":"2.0","id":1,"result":"sixteen"}"#]).await;
        let adapter = EvmRpcAdapter::new("ethereum", url).unwrap();
        assert!(adapter.get_latest_height().await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn evm_surfaces_a_json_rpc_error() {
        let (url, server) = rpc_server(vec![
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"boom"}}"#,
        ])
        .await;
        let adapter = EvmRpcAdapter::new("ethereum", url).unwrap();
        assert!(adapter.get_latest_height().await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn solana_reads_the_latest_slot() {
        let (url, server) =
            rpc_server(vec![r#"{"jsonrpc":"2.0","id":1,"result":480480571}"#]).await;
        let adapter = SolanaRpcAdapter::new("solana", url).unwrap();
        assert_eq!(adapter.get_latest_height().await.unwrap(), 480_480_571);
        assert_eq!(adapter.get_chain_identity().await, "solana:svm");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn prepare_and_verify_fail_closed() {
        let adapter = EvmRpcAdapter::new("ethereum", "http://127.0.0.1:1").unwrap();
        assert!(adapter
            .prepare_unsigned_transaction(json!({"to": "0x0"}))
            .await
            .is_err());
        assert!(!adapter
            .verify_state_proof(json!({"root": "0x0"}))
            .await
            .unwrap());

        let adapter = SolanaRpcAdapter::new("solana", "http://127.0.0.1:1").unwrap();
        assert!(adapter
            .prepare_unsigned_transaction(json!({"to": "1111"}))
            .await
            .is_err());
        assert!(!adapter
            .verify_state_proof(json!({"root": "1111"}))
            .await
            .unwrap());
    }

    #[test]
    fn rejects_non_http_urls_and_empty_chain_ids() {
        assert!(EvmRpcAdapter::new("ethereum", "ftp://example.com").is_err());
        assert!(EvmRpcAdapter::new("", "https://example.com").is_err());
        assert!(SolanaRpcAdapter::new("solana", "not-a-url").is_err());
    }
}
