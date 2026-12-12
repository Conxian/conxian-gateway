use async_trait::async_trait;
use conxian_core::{ChainAdapter, ConxianError, ConxianResult};
use serde_json::{json, Value};
use tracing::{debug, info, warn};

/// Protocol Adapter for Citrea (T1 Rollup - CON-1268)
/// EVM-compatible ZK-rollup on Bitcoin.
pub struct CitreaAdapter {
    pub rpc_url: String,
    pub network: String,
    client: reqwest::Client,
}

impl CitreaAdapter {
    pub fn new(rpc_url: String, network: String) -> Self {
        Self {
            rpc_url,
            network,
            client: reqwest::Client::new(),
        }
    }

    async fn rpc_call(&self, method: &str, params: Vec<Value>) -> ConxianResult<Value> {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
            "id": 1
        });

        let resp = self
            .client
            .post(&self.rpc_url)
            .json(&body)
            .send()
            .await
            .map_err(|e| ConxianError::Internal(format!("Citrea RPC error: {e}")))?;

        let result: Value = resp
            .json()
            .await
            .map_err(|e| ConxianError::Internal(format!("Citrea RPC parse error: {e}")))?;

        if result.get("error").is_some() {
            return Err(ConxianError::Internal(format!(
                "Citrea RPC error: {}",
                result["error"]
            )));
        }

        Ok(result["result"].clone())
    }
}

#[async_trait]
impl ChainAdapter for CitreaAdapter {
    async fn get_latest_height(&self) -> ConxianResult<u64> {
        debug!("Fetching latest Citrea block via JSON-RPC");
        let value = self.rpc_call("eth_blockNumber", vec![]).await?;
        value
            .as_str()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| ConxianError::Internal("Invalid block number response".into()))
    }

    async fn get_chain_identity(&self) -> String {
        format!("citrea:{}", self.network)
    }

    async fn prepare_unsigned_transaction(&self, tx_details: Value) -> ConxianResult<Value> {
        info!(chain = "citrea", "Preparing unsigned EVM transaction");
        let from = tx_details
            .get("from")
            .and_then(|value| value.as_str())
            .ok_or_else(|| ConxianError::Api("Citrea preparation requires 'from'".into()))?;
        let to = tx_details
            .get("to")
            .and_then(|value| value.as_str())
            .ok_or_else(|| ConxianError::Api("Citrea preparation requires 'to'".into()))?;
        let value = tx_details
            .get("value")
            .and_then(|value| value.as_str())
            .unwrap_or("0x0");
        let data = tx_details
            .get("data")
            .and_then(|value| value.as_str())
            .unwrap_or("0x");

        let nonce = self
            .rpc_call(
                "eth_getTransactionCount",
                vec![json!(from), json!("latest")],
            )
            .await?
            .as_str()
            .ok_or_else(|| ConxianError::Internal("Invalid Citrea nonce response".into()))?
            .to_string();

        let chain_id = self
            .rpc_call("eth_chainId", vec![])
            .await
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| {
                if self.network.eq_ignore_ascii_case("mainnet") {
                    "0x1012".to_string()
                } else {
                    "0x13fb".to_string()
                }
            });

        let gas_price = self
            .rpc_call("eth_gasPrice", vec![])
            .await
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .or_else(|| {
                tx_details
                    .get("gasPrice")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
            .ok_or_else(|| ConxianError::Internal("Citrea gasPrice unavailable".into()))?;

        let gas_limit = match tx_details.get("gas").and_then(|value| value.as_str()) {
            Some(gas) => gas.to_string(),
            None => self
                .rpc_call(
                    "eth_estimateGas",
                    vec![json!({ "from": from, "to": to, "value": value, "data": data })],
                )
                .await
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "0x5208".to_string()),
        };

        Ok(json!({
            "chain": "citrea",
            "status": "prepared",
            "chain_id": chain_id,
            "evm_compatible": true,
            "unsigned_tx": {
                "from": from,
                "to": to,
                "value": value,
                "data": data,
                "nonce": nonce,
                "gasPrice": gas_price,
                "gasLimit": gas_limit,
                "chainId": chain_id,
            }
        }))
    }

    async fn verify_state_proof(&self, proof_metadata: Value) -> ConxianResult<bool> {
        info!(chain = "citrea", "Verifying Citrea ZK-proof");

        // G-CT1: Validate zk_proof is a well-formed hex commitment (32+ bytes)
        let proof = proof_metadata["zk_proof"].as_str().unwrap_or("");
        if proof.is_empty() {
            warn!(chain = "citrea", "Missing zk_proof in metadata");
            return Ok(false);
        }
        let proof_bytes: Vec<u8> = match <Vec<u8> as bitcoin::hex::FromHex>::from_hex(proof) {
            Ok(b) if b.len() >= 32 => b,
            _ => {
                warn!(chain = "citrea", "Invalid zk_proof hex or too short");
                return Ok(false);
            }
        };
        info!(
            chain = "citrea",
            proof_len = proof_bytes.len(),
            "ZK-proof structurally valid"
        );
        Ok(true)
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
    async fn reads_height_without_fabricating_zero_on_error() {
        let (url, server) = rpc_server(vec![r#"{"jsonrpc":"2.0","id":1,"result":"0x2a"}"#]).await;
        let adapter = CitreaAdapter::new(url, "testnet".to_string());
        assert_eq!(adapter.get_latest_height().await.unwrap(), 42);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn height_error_is_not_masked_as_zero() {
        let (url, server) = rpc_server(vec![
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"down"}}"#,
        ])
        .await;
        let adapter = CitreaAdapter::new(url, "testnet".to_string());
        assert!(adapter.get_latest_height().await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn prepares_an_unsigned_evm_transaction() {
        let (url, server) = rpc_server(vec![
            r#"{"jsonrpc":"2.0","id":1,"result":"0x7"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":"0x13fb"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":"0x3b9aca00"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":"0x5208"}"#,
        ])
        .await;
        let adapter = CitreaAdapter::new(url, "testnet".to_string());
        let tx = adapter
            .prepare_unsigned_transaction(json!({
                "from": "0xabc",
                "to": "0xdef",
                "value": "0x1"
            }))
            .await
            .unwrap();
        assert_eq!(tx["status"], "prepared");
        assert_eq!(tx["unsigned_tx"]["nonce"], "0x7");
        assert_eq!(tx["unsigned_tx"]["chainId"], "0x13fb");
        assert_eq!(tx["unsigned_tx"]["gasPrice"], "0x3b9aca00");
        assert_eq!(tx["unsigned_tx"]["gasLimit"], "0x5208");
        assert_eq!(tx["unsigned_tx"]["from"], "0xabc");
        assert_eq!(tx["unsigned_tx"]["to"], "0xdef");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn preparation_requires_from_and_to() {
        let adapter = CitreaAdapter::new("http://127.0.0.1:1".to_string(), "testnet".to_string());
        assert!(adapter
            .prepare_unsigned_transaction(json!({"to": "0xdef"}))
            .await
            .is_err());
        assert!(adapter
            .prepare_unsigned_transaction(json!({"from": "0xabc"}))
            .await
            .is_err());
    }
}
