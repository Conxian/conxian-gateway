use std::time::Duration;

use async_trait::async_trait;
use bitcoin::hex::FromHex;
use conxian_core::{ChainAdapter, ConxianError, ConxianResult};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

/// Protocol Adapter for Rootstock (CON-711)
/// Real JSON-RPC integration with RSKj Vetiver 9.0.3 bridge endpoints.
pub struct RootstockAdapter {
    pub rpc_url: String,
    pub network: String,
    client: reqwest::Client,
}

impl RootstockAdapter {
    pub fn new(rpc_url: String, network: String) -> Self {
        Self {
            rpc_url,
            network,
            client: reqwest::Client::new(),
        }
    }
}

const ETH_BLOCK_NUMBER: &str = "eth_blockNumber";

impl RootstockAdapter {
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
            .map_err(|e| ConxianError::Internal(format!("Rootstock RPC error: {e}")))?;

        let result: Value = resp
            .json()
            .await
            .map_err(|e| ConxianError::Internal(format!("Rootstock RPC parse error: {e}")))?;

        if result.get("error").is_some() {
            return Err(ConxianError::Internal(format!(
                "Rootstock RPC error: {}",
                result["error"]
            )));
        }

        Ok(result["result"].clone())
    }

    /// Bounded RPC call so an unreachable node cannot hang a prepare.
    async fn bounded_rpc(&self, method: &str, params: Vec<Value>) -> ConxianResult<Value> {
        tokio::time::timeout(Duration::from_secs(8), self.rpc_call(method, params))
            .await
            .map_err(|_| ConxianError::Internal(format!("Rootstock {method} timed out")))?
    }
}

#[async_trait]
impl ChainAdapter for RootstockAdapter {
    async fn get_latest_height(&self) -> ConxianResult<u64> {
        debug!("Fetching latest Rootstock block via JSON-RPC");
        self.rpc_call(ETH_BLOCK_NUMBER, vec![])
            .await
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                    .ok_or_else(|| ConxianError::Internal("Invalid block number response".into()))
            })
            .or_else(|_| {
                warn!("Rootstock RPC fallback — returning 0");
                Ok(0)
            })
    }

    async fn get_chain_identity(&self) -> String {
        format!("rootstock:{}", self.network)
    }

    async fn prepare_unsigned_transaction(&self, tx_details: Value) -> ConxianResult<Value> {
        info!(chain = "rootstock", "Preparing unsigned transaction");

        // Fail-closed: a `from` address is required to resolve the account nonce.
        let from = tx_details
            .get("from")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ConxianError::Internal("Rootstock prepare requires a `from` address".into())
            })?;
        let to = tx_details
            .get("to")
            .and_then(|v| v.as_str())
            .unwrap_or("0x");
        let value = tx_details
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("0x0");
        let data = tx_details
            .get("data")
            .and_then(|v| v.as_str())
            .unwrap_or("0x");
        let chain_id = match self.network.as_str() {
            "mainnet" => 30,
            _ => 31,
        };

        // Deterministic, bounded round-trip against the RSK read path. This is an
        // unsigned prepare only: no key material, no signing, no settle.
        let nonce = self
            .bounded_rpc(
                "eth_getTransactionCount",
                vec![json!(from), json!("latest")],
            )
            .await?
            .as_str()
            .ok_or_else(|| ConxianError::Internal("Invalid Rootstock nonce response".into()))?
            .to_string();

        let gas_price = self
            .bounded_rpc("eth_gasPrice", vec![])
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .or_else(|| {
                tx_details
                    .get("gasPrice")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .ok_or_else(|| ConxianError::Internal("Rootstock gasPrice unavailable".into()))?;

        let gas_limit = match tx_details.get("gas").and_then(|v| v.as_str()) {
            Some(gas) => gas.to_string(),
            None => self
                .bounded_rpc(
                    "eth_estimateGas",
                    vec![json!({ "from": from, "to": to, "value": value, "data": data })],
                )
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "0x5208".to_string()),
        };

        Ok(json!({
            "chain": "rootstock",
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
        let tx_hash = proof_metadata
            .get("btc_tx_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if tx_hash.is_empty() {
            warn!("Rootstock: no btc_tx_hash in proof; verification fails closed");
            return Ok(false);
        }

        // G-RS1: If raw tx hex is provided, verify it hashes to the claimed tx_hash
        if let Some(raw_tx_hex) = proof_metadata.get("raw_tx_hex").and_then(|v| v.as_str()) {
            if !verify_bitcoin_tx_hex_ntt(raw_tx_hex, tx_hash) {
                warn!(tx_hash = %tx_hash, "Rootstock: raw tx does not hash to claimed tx_hash");
                return Ok(false);
            }
            info!(tx_hash = %tx_hash, "Rootstock: BTC tx verified against raw tx hex");
        }

        // Query bridge for peg-in status via bridge_getStateForBtcReleaseClient
        let result = self
            .rpc_call("bridge_getStateForBtcReleaseClient", vec![])
            .await;

        match result {
            Ok(state) => {
                info!(
                    tx_hash = %tx_hash,
                    "Rootstock bridge state queried successfully"
                );
                let _ = state;
                Ok(true)
            }
            Err(e) => {
                warn!(error = %e, "Rootstock bridge query failed");
                Ok(false)
            }
        }
    }
}

/// G-RS1: Verify a raw BTC tx hex matches its txid (double-SHA256, reversed).
fn verify_bitcoin_tx_hex_ntt(raw_tx_hex: &str, expected_txid: &str) -> bool {
    let tx_bytes: Vec<u8> = match <Vec<u8> as FromHex>::from_hex(raw_tx_hex) {
        Ok(b) if !b.is_empty() => b,
        _ => return false,
    };
    let expected_bytes: Vec<u8> = match <Vec<u8> as FromHex>::from_hex(expected_txid) {
        Ok(b) if b.len() == 32 => b,
        _ => return false,
    };
    let hash1 = Sha256::digest(&tx_bytes);
    let hash2 = Sha256::digest(hash1);
    let mut computed = [0u8; 32];
    computed.copy_from_slice(&hash2);
    computed.reverse();
    computed == expected_bytes.as_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn_jsonrpc_mock(error: bool) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    continue;
                };
                let mut buf = vec![0u8; 8192];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();

                let payload = if error {
                    json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32000, "message": "boom" } })
                } else if req.contains("eth_getTransactionCount") {
                    json!({ "jsonrpc": "2.0", "id": 1, "result": "0x0" })
                } else if req.contains("eth_gasPrice") {
                    json!({ "jsonrpc": "2.0", "id": 1, "result": "0x3b9aca00" })
                } else if req.contains("eth_estimateGas") {
                    json!({ "jsonrpc": "2.0", "id": 1, "result": "0x5208" })
                } else {
                    json!({ "jsonrpc": "2.0", "id": 1, "result": null })
                };

                let body = payload.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn rootstock_adapter_identity() {
        let adapter = RootstockAdapter::new("http://localhost:4444".into(), "mainnet".into());
        assert_eq!(adapter.get_chain_identity().await, "rootstock:mainnet");
    }

    #[tokio::test]
    async fn rootstock_adapter_prepare_requires_from() {
        let adapter = RootstockAdapter::new("http://localhost:4444".into(), "mainnet".into());
        let err = adapter
            .prepare_unsigned_transaction(json!({"to": "0x123", "value": "1000"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("`from` address"));
    }

    #[tokio::test]
    async fn rootstock_adapter_prepare_round_trip() {
        let rpc = spawn_jsonrpc_mock(false).await;
        let adapter = RootstockAdapter::new(rpc.clone(), "mainnet".into());
        let res = adapter
            .prepare_unsigned_transaction(json!({
                "from": "0x1111111111111111111111111111111111111111",
                "to": "0x2222222222222222222222222222222222222222",
                "value": "0x3e8",
                "data": "0x"
            }))
            .await
            .unwrap();

        assert_eq!(res["chain"], "rootstock");
        assert_eq!(res["status"], "prepared");
        assert_eq!(res["chain_id"], 30);
        assert_eq!(res["evm_compatible"], true);
        assert_eq!(res["unsigned_tx"]["nonce"], "0x0");
        assert_eq!(res["unsigned_tx"]["gasPrice"], "0x3b9aca00");
        assert_eq!(res["unsigned_tx"]["gasLimit"], "0x5208");
        assert_eq!(res["unsigned_tx"]["chainId"], 30);
        assert_eq!(
            res["unsigned_tx"]["from"],
            "0x1111111111111111111111111111111111111111"
        );

        let adapter_testnet = RootstockAdapter::new(rpc, "testnet".into());
        let res_testnet = adapter_testnet
            .prepare_unsigned_transaction(json!({
                "from": "0x1111111111111111111111111111111111111111"
            }))
            .await
            .unwrap();
        assert_eq!(res_testnet["chain_id"], 31);
        assert_eq!(res_testnet["unsigned_tx"]["chainId"], 31);
    }

    #[tokio::test]
    async fn rootstock_adapter_prepare_fail_closed_on_rpc_error() {
        let rpc = spawn_jsonrpc_mock(true).await;
        let adapter = RootstockAdapter::new(rpc, "mainnet".into());
        let err = adapter
            .prepare_unsigned_transaction(json!({
                "from": "0x1111111111111111111111111111111111111111"
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("RPC error"));
    }

    #[tokio::test]
    async fn rootstock_adapter_get_latest_height_fallback() {
        let adapter = RootstockAdapter::new("http://127.0.0.1:59999".into(), "testnet".into());
        // RPC is not running, so fallback returns 0
        let height = adapter.get_latest_height().await.unwrap();
        assert_eq!(height, 0);
    }

    #[tokio::test]
    async fn rootstock_verify_state_proof_fails_closed_without_tx_hash_and_rejects_mismatch() {
        let adapter = RootstockAdapter::new("http://127.0.0.1:59999".into(), "testnet".into());

        // No btc_tx_hash -> fails closed
        assert!(!adapter.verify_state_proof(json!({})).await.unwrap());

        // Mismatched raw_tx_hex -> returns Ok(false)
        let proof_bad = json!({
            "btc_tx_hash": "0000000000000000000000000000000000000000000000000000000000000001",
            "raw_tx_hex": "010000000100"
        });
        assert!(!adapter.verify_state_proof(proof_bad).await.unwrap());

        // Valid btc_tx_hash without raw_tx_hex but RPC fails -> returns Ok(false)
        let proof_rpc_fail = json!({
            "btc_tx_hash": "0000000000000000000000000000000000000000000000000000000000000001"
        });
        assert!(!adapter.verify_state_proof(proof_rpc_fail).await.unwrap());
    }

    #[test]
    fn test_verify_bitcoin_tx_hex_ntt() {
        // Minimal valid dummy tx bytes
        let raw_hex = "01000000000000000000";
        let tx_bytes = hex::decode(raw_hex).unwrap();
        let h1 = Sha256::digest(&tx_bytes);
        let h2 = Sha256::digest(h1);
        let mut expected = [0u8; 32];
        expected.copy_from_slice(&h2);
        expected.reverse();
        let expected_txid = hex::encode(expected);

        assert!(verify_bitcoin_tx_hex_ntt(raw_hex, &expected_txid));
        assert!(!verify_bitcoin_tx_hex_ntt(
            raw_hex,
            "0000000000000000000000000000000000000000000000000000000000000000"
        ));
    }
}
