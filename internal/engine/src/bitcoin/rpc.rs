use async_trait::async_trait;
use bitcoincore_rpc::{Auth, Client, RpcApi};
use conxian_core::{BlockInfo, ConxianError, ConxianResult};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

#[async_trait]
pub trait BitcoinRpc: Send + Sync {
    async fn get_block_count(&self) -> ConxianResult<u64>;
    async fn get_block_info(&self, height: u64) -> ConxianResult<BlockInfo>;
    async fn get_network_info(&self) -> ConxianResult<String>;

    async fn submit_rbf_replacement(
        &self,
        _txid: &str,
        _target_fee_rate_sat_vb: u64,
    ) -> ConxianResult<Option<String>> {
        Ok(None)
    }

    async fn submit_cpfp_child(
        &self,
        _parent_txid: &str,
        _target_fee_rate_sat_vb: u64,
    ) -> ConxianResult<Option<String>> {
        Ok(None)
    }
}

pub struct BitcoinRpcClient {
    pub(super) client: Arc<Client>,
    http: reqwest::Client,
    url: String,
    auth: Option<(String, String)>,
}

impl BitcoinRpcClient {
    pub fn new(url: &str, user: &str, pass: &str) -> ConxianResult<Self> {
        let url = url.trim();
        let user = user.trim();

        if url.is_empty() {
            return Err(ConxianError::Bitcoin(
                "Invalid Bitcoin RPC URL: URL is empty".to_string(),
            ));
        }

        let auth = match (user.is_empty(), pass.is_empty()) {
            (true, true) => Auth::None,
            (false, false) => Auth::UserPass(user.to_string(), pass.to_string()),
            (true, false) => {
                return Err(ConxianError::Bitcoin(
                    "Invalid Bitcoin RPC auth: password set but username is empty".to_string(),
                ));
            }
            (false, true) => {
                return Err(ConxianError::Bitcoin(
                    "Invalid Bitcoin RPC auth: username set but password is empty".to_string(),
                ));
            }
        };
        let auth_parts = match &auth {
            Auth::UserPass(user, pass) => Some((user.clone(), pass.clone())),
            _ => None,
        };
        let client = Client::new(url, auth)
            .map_err(|e: bitcoincore_rpc::Error| ConxianError::Bitcoin(e.to_string()))?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                ConxianError::Bitcoin(format!("Bitcoin RPC HTTP client init failed: {e}"))
            })?;
        Ok(Self {
            client: Arc::new(client),
            http,
            url: url.to_string(),
            auth: auth_parts,
        })
    }

    async fn call<T: DeserializeOwned>(&self, method: &str, params: Value) -> ConxianResult<T> {
        let mut request = self.http.post(&self.url).json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }));
        if let Some((user, pass)) = &self.auth {
            request = request.basic_auth(user, Some(pass));
        }
        let response = request.send().await.map_err(|e| {
            ConxianError::Bitcoin(format!("Bitcoin RPC {method} request failed: {e}"))
        })?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|e| {
            ConxianError::Bitcoin(format!("Bitcoin RPC {method} returned invalid JSON: {e}"))
        })?;
        if !status.is_success() {
            return Err(ConxianError::Bitcoin(format!(
                "Bitcoin RPC {method} returned HTTP {status}: {body}"
            )));
        }
        if let Some(error) = body.get("error").filter(|error| !error.is_null()) {
            return Err(ConxianError::Bitcoin(format!(
                "Bitcoin RPC {method} error: {error}"
            )));
        }
        let result = body.get("result").cloned().ok_or_else(|| {
            ConxianError::Bitcoin(format!("Bitcoin RPC {method} response has no result"))
        })?;
        serde_json::from_value(result).map_err(|e| {
            ConxianError::Bitcoin(format!("Bitcoin RPC {method} result decode failed: {e}"))
        })
    }
}

#[async_trait]
impl BitcoinRpc for BitcoinRpcClient {
    async fn get_block_count(&self) -> ConxianResult<u64> {
        self.call("getblockcount", json!([])).await
    }

    async fn get_block_info(&self, height: u64) -> ConxianResult<BlockInfo> {
        let hash: String = self.call("getblockhash", json!([height])).await?;
        let header: Value = self.call("getblockheader", json!([hash])).await?;
        let timestamp = header.get("time").and_then(Value::as_u64).ok_or_else(|| {
            ConxianError::Bitcoin(format!("Bitcoin RPC getblockheader {hash} has no time"))
        })?;
        Ok(BlockInfo {
            hash,
            height,
            timestamp,
        })
    }

    async fn get_network_info(&self) -> ConxianResult<String> {
        let info: Value = self.call("getblockchaininfo", json!([])).await?;
        info.get("chain")
            .and_then(Value::as_str)
            .map(|chain| chain.to_string())
            .ok_or_else(|| {
                ConxianError::Bitcoin("Bitcoin RPC getblockchaininfo has no chain".to_string())
            })
    }

    async fn submit_rbf_replacement(
        &self,
        txid: &str,
        target_fee_rate_sat_vb: u64,
    ) -> ConxianResult<Option<String>> {
        let txid = txid.trim().to_string();
        if txid.is_empty() {
            return Err(ConxianError::Bitcoin(
                "Cannot bump fee: txid is empty".to_string(),
            ));
        }

        if target_fee_rate_sat_vb == 0 {
            return Err(ConxianError::Bitcoin(format!(
                "Cannot bump fee for tx {}: target fee rate must be > 0 sat/vB",
                txid
            )));
        }

        let client = self.client.clone();
        tokio::task::spawn_blocking(move || {
            let params = vec![
                json!(txid.clone()),
                json!({
                    "fee_rate": target_fee_rate_sat_vb,
                }),
            ];

            let response: Value =
                client
                    .call("bumpfee", &params)
                    .map_err(|e: bitcoincore_rpc::Error| {
                        ConxianError::Bitcoin(format!(
                            "Bitcoin Core bumpfee failed for tx {} at {} sat/vB: {}",
                            txid, target_fee_rate_sat_vb, e
                        ))
                    })?;

            let replacement_txid = response
                .get("txid")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ConxianError::Bitcoin(format!(
                        "Bitcoin Core bumpfee returned no replacement txid for tx {}",
                        txid
                    ))
                })?
                .to_string();

            Ok(Some(replacement_txid))
        })
        .await
        .map_err(|e: tokio::task::JoinError| ConxianError::Internal(e.to_string()))?
    }

    async fn submit_cpfp_child(
        &self,
        parent_txid: &str,
        target_fee_rate_sat_vb: u64,
    ) -> ConxianResult<Option<String>> {
        let parent_txid = parent_txid.trim();
        if parent_txid.is_empty() {
            return Err(ConxianError::Bitcoin(
                "CPFP child submission is not supported: parent txid is empty".to_string(),
            ));
        }

        Err(ConxianError::Bitcoin(format!(
            "CPFP child submission is not supported for parent tx {} at {} sat/vB: this adapter cannot safely construct and sign child transactions without wallet UTXO and key context",
            parent_txid,
            target_fee_rate_sat_vb
        )))
    }
}

/// Read-only Esplora client for Liquid.
///
/// Blockstream's public Liquid Esplora API (or a self-hosted electrs/esplora)
/// exposes the same read surface the Liquid adapter needs: tip height, block
/// hash by height, and block metadata. This keeps the gateway on a public
/// Liquid endpoint without requiring a local Elements JSON-RPC node.
pub struct EsploraRpc {
    base_url: String,
    network: String,
    http: reqwest::Client,
}

impl EsploraRpc {
    pub fn new(base_url: &str, network: impl Into<String>) -> ConxianResult<Self> {
        let base_url = base_url.trim().trim_end_matches('/');
        if base_url.is_empty() {
            return Err(ConxianError::Bitcoin(
                "Invalid Esplora URL: URL is empty".to_string(),
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| ConxianError::Bitcoin(format!("Esplora HTTP client init failed: {e}")))?;
        Ok(Self {
            base_url: base_url.to_string(),
            network: network.into(),
            http,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_text(&self, path: &str) -> ConxianResult<String> {
        let response = self
            .http
            .get(self.url(path))
            .send()
            .await
            .map_err(|e| ConxianError::Bitcoin(format!("Esplora GET {path} failed: {e}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ConxianError::Bitcoin(format!("Esplora GET {path} body failed: {e}")))?;
        if !status.is_success() {
            return Err(ConxianError::Bitcoin(format!(
                "Esplora GET {path} returned HTTP {status}"
            )));
        }
        Ok(text.trim().to_string())
    }

    async fn get_json(&self, path: &str) -> ConxianResult<Value> {
        let response = self
            .http
            .get(self.url(path))
            .send()
            .await
            .map_err(|e| ConxianError::Bitcoin(format!("Esplora GET {path} failed: {e}")))?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|e| {
            ConxianError::Bitcoin(format!("Esplora GET {path} returned invalid JSON: {e}"))
        })?;
        if !status.is_success() {
            return Err(ConxianError::Bitcoin(format!(
                "Esplora GET {path} returned HTTP {status}"
            )));
        }
        Ok(body)
    }
}

#[async_trait]
impl BitcoinRpc for EsploraRpc {
    async fn get_block_count(&self) -> ConxianResult<u64> {
        let text = self.get_text("/blocks/tip/height").await?;
        text.parse::<u64>()
            .map_err(|e| ConxianError::Bitcoin(format!("Esplora tip height is not a number: {e}")))
    }

    async fn get_block_info(&self, height: u64) -> ConxianResult<BlockInfo> {
        let hash = self.get_text(&format!("/block-height/{height}")).await?;
        if hash.is_empty() {
            return Err(ConxianError::Bitcoin(format!(
                "Esplora has no block hash for height {height}"
            )));
        }
        let block = self.get_json(&format!("/block/{hash}")).await?;
        let timestamp = block
            .get("timestamp")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                ConxianError::Bitcoin(format!("Esplora block {hash} has no timestamp"))
            })?;
        Ok(BlockInfo {
            hash,
            height,
            timestamp,
        })
    }

    async fn get_network_info(&self) -> ConxianResult<String> {
        Ok(self.network.clone())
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
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn reads_block_count_and_info_over_http_json_rpc() {
        let (url, server) = rpc_server(vec![
            r#"{"result":42,"error":null,"id":1}"#,
            r#"{"result":"abc","error":null,"id":1}"#,
            r#"{"result":{"time":123},"error":null,"id":1}"#,
            r#"{"result":{"chain":"main"},"error":null,"id":1}"#,
        ])
        .await;
        let client = BitcoinRpcClient::new(&url, "", "").unwrap();

        assert_eq!(client.get_block_count().await.unwrap(), 42);
        let info = client.get_block_info(42).await.unwrap();
        assert_eq!(info.hash, "abc");
        assert_eq!(info.height, 42);
        assert_eq!(info.timestamp, 123);
        assert_eq!(client.get_network_info().await.unwrap(), "main");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn esplora_reads_tip_height_and_block_info() {
        let (url, server) = rpc_server(vec![
            "4184695",
            "f5e7fe5f39d6f1fe7dbb238cdd8f4575b1ad67611cbee57f03ebb560e81ab876",
            r#"{"timestamp":1797051250}"#,
        ])
        .await;
        let rpc = EsploraRpc::new(&url, "liquid").unwrap();

        assert_eq!(rpc.get_block_count().await.unwrap(), 4_184_695);
        let info = rpc.get_block_info(4_184_695).await.unwrap();
        assert_eq!(info.height, 4_184_695);
        assert_eq!(info.timestamp, 1_797_051_250);
        assert_eq!(
            info.hash,
            "f5e7fe5f39d6f1fe7dbb238cdd8f4575b1ad67611cbee57f03ebb560e81ab876"
        );
        assert_eq!(rpc.get_network_info().await.unwrap(), "liquid");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn esplora_rejects_an_empty_url() {
        assert!(EsploraRpc::new("   ", "liquid").is_err());
    }

    #[tokio::test]
    async fn esplora_surfaces_a_non_numeric_tip_height() {
        let (url, server) = rpc_server(vec!["not-a-height"]).await;
        let rpc = EsploraRpc::new(&url, "liquid").unwrap();
        assert!(rpc.get_block_count().await.is_err());
        server.await.unwrap();
    }
}
