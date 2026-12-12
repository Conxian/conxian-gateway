//! Verified public RPC endpoint directory, aligned with the Core chain taxonomy.
//!
//! This is a static, read-only directory. It opens no connections, takes no
//! custody, and makes no production-support claim. An entry is:
//!
//! * `verified` — a public mainnet endpoint was probed successfully on
//!   `verified_at`;
//! * `testnet_only` — only a testnet endpoint was verified;
//! * `unavailable` — no public endpoint was verified; configure a private one.
//!
//! `ALL_CHAINS` from `lib-conxian-core` is the coverage contract: every Core
//! chain variant appears exactly once. A chain with no entry is a bug, not an
//! implicit "unsupported" claim.

use axum::Json;
use lib_conxian_core::capability::CHAIN_TAXONOMY_VERSION;
use lib_conxian_core::control_model::{chain_family_for, Chain, ChainFamily, ALL_CHAINS};
use serde::Serialize;
use serde_json::{json, Value};

/// Date the endpoints below were probed from the gateway environment.
pub const VERIFIED_AT: &str = "2026-12-12";

#[derive(Debug, Clone, Serialize)]
pub struct Probe {
    /// JSON-RPC method, or `GET <path>` for REST/Esplora.
    pub method: &'static str,
    /// JSON-RPC params; `null` for REST/Esplora.
    pub params: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct RpcEndpoint {
    pub chain: Chain,
    pub family: ChainFamily,
    /// `json_rpc`, `rest`, `esplora`, or `none`.
    pub transport: &'static str,
    pub endpoint: Option<&'static str>,
    pub probe: Option<Probe>,
    /// `verified`, `testnet_only`, or `unavailable`.
    pub status: &'static str,
    pub verified_at: Option<&'static str>,
    pub note: Option<&'static str>,
}

/// Build one entry per Core chain.
pub fn catalog() -> Vec<RpcEndpoint> {
    ALL_CHAINS.iter().map(entry_for).collect()
}

fn entry_for(chain: &Chain) -> RpcEndpoint {
    let (transport, endpoint, method, params, status, note) = match chain {
        // ── Bitcoin L1 and native ──
        Chain::Bitcoin => (
            "json_rpc",
            Some("https://bitcoin-rpc.publicnode.com"),
            Some("getblockcount"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Liquid => (
            "esplora",
            Some("https://blockstream.info/liquid/api"),
            Some("GET /blocks/tip/height"),
            None,
            "verified",
            None,
        ),
        Chain::Stacks => (
            "rest",
            Some("https://api.mainnet.hiro.so"),
            Some("GET /v2/info"),
            None,
            "verified",
            None,
        ),
        Chain::Rootstock => (
            "json_rpc",
            Some("https://public-node.rsk.co"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Babylon => (
            "rest",
            Some("https://babylon-rest.publicnode.com"),
            Some("GET /babylon/btclightclient/v1/tip"),
            None,
            "verified",
            None,
        ),
        Chain::Lightning => (
            "none",
            None,
            None,
            None,
            "unavailable",
            Some("Lightning is reached through an operator NWC/LND connection; there is no public endpoint"),
        ),

        // ── Bitcoin-adjacent EVM / sidechains ──
        Chain::Bob => (
            "json_rpc",
            Some("https://rpc.gobob.xyz"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Hemi => (
            "json_rpc",
            Some("https://rpc.hemi.network/rpc"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Bitlayer => (
            "json_rpc",
            Some("https://rpc.bitlayer.org"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Merlin => (
            "json_rpc",
            Some("https://rpc.merlinchain.io"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Bsquared => (
            "json_rpc",
            Some("https://rpc.bsquared.network"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Citrea => (
            "json_rpc",
            Some("https://rpc.testnet.citrea.xyz"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "testnet_only",
            Some("Only the Citrea testnet endpoint was verified; a mainnet endpoint is not published here"),
        ),
        Chain::Botanix => (
            "none",
            None,
            None,
            None,
            "unavailable",
            Some("The public Botanix RPC timed out on 2026-12-12; configure a private endpoint"),
        ),

        // ── Cross-ecosystem EVM ──
        Chain::Ethereum => (
            "json_rpc",
            Some("https://ethereum-rpc.publicnode.com"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Base => (
            "json_rpc",
            Some("https://base-rpc.publicnode.com"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Arbitrum => (
            "json_rpc",
            Some("https://arbitrum-one-rpc.publicnode.com"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Optimism => (
            "json_rpc",
            Some("https://optimism-rpc.publicnode.com"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Polygon => (
            "json_rpc",
            Some("https://polygon-bor-rpc.publicnode.com"),
            Some("eth_blockNumber"),
            Some(json!([])),
            "verified",
            None,
        ),

        // ── Cosmos / IBC ──
        Chain::CosmosHub => (
            "rest",
            Some("https://cosmos-rest.publicnode.com"),
            Some("GET /cosmos/base/tendermint/v1beta1/blocks/latest"),
            None,
            "verified",
            None,
        ),
        Chain::Osmosis => (
            "rest",
            Some("https://osmosis-rest.publicnode.com"),
            Some("GET /cosmos/base/tendermint/v1beta1/blocks/latest"),
            None,
            "verified",
            None,
        ),
        Chain::Celestia => (
            "rest",
            Some("https://celestia-rest.publicnode.com"),
            Some("GET /cosmos/base/tendermint/v1beta1/blocks/latest"),
            None,
            "verified",
            None,
        ),

        // ── Solana / Move / Substrate ──
        Chain::Solana => (
            "json_rpc",
            Some("https://api.mainnet-beta.solana.com"),
            Some("getSlot"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Aptos => (
            "rest",
            Some("https://fullnode.mainnet.aptoslabs.com/v1"),
            Some("GET /"),
            None,
            "verified",
            None,
        ),
        Chain::Polkadot => (
            "json_rpc",
            Some("https://polkadot-rpc.publicnode.com"),
            Some("chain_getHeader"),
            Some(json!([])),
            "verified",
            None,
        ),
        Chain::Kusama => (
            "json_rpc",
            Some("https://kusama-rpc.publicnode.com"),
            Some("chain_getHeader"),
            Some(json!([])),
            "verified",
            None,
        ),

        // ── Explicitly unavailable ──
        Chain::Starknet => (
            "none",
            None,
            None,
            None,
            "unavailable",
            Some("The public Blast Starknet endpoint was discontinued; configure a private Starknet RPC"),
        ),
        Chain::Sui => (
            "none",
            None,
            None,
            None,
            "unavailable",
            Some("Sui public fullnodes no longer serve JSON-RPC; configure a gRPC endpoint"),
        ),

        // ── No verified public endpoint yet ──
        _ => (
            "none",
            None,
            None,
            None,
            "unavailable",
            Some("No public RPC endpoint was verified; configure a private endpoint"),
        ),
    };

    RpcEndpoint {
        chain: chain.clone(),
        family: chain_family_for(chain),
        transport,
        endpoint,
        probe: method.map(|method| Probe {
            method,
            params: params.unwrap_or(Value::Null),
        }),
        status,
        verified_at: endpoint.map(|_| VERIFIED_AT),
        note,
    }
}

/// `GET /api/v1/chains/rpc` — static directory, safe to serve without auth.
pub async fn list_rpc_catalog() -> Json<Value> {
    let chains = catalog();
    let verified = chains
        .iter()
        .filter(|entry| entry.status == "verified")
        .count();
    let testnet_only = chains
        .iter()
        .filter(|entry| entry.status == "testnet_only")
        .count();
    let unavailable = chains
        .iter()
        .filter(|entry| entry.status == "unavailable")
        .count();
    Json(json!({
        "taxonomy_version": CHAIN_TAXONOMY_VERSION,
        "verified_at": VERIFIED_AT,
        "coverage": {
            "total": chains.len(),
            "verified_mainnet": verified,
            "testnet_only": testnet_only,
            "unavailable": unavailable,
        },
        "chains": chains,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn chain_name(chain: &Chain) -> String {
        serde_json::to_value(chain)
            .expect("chain serializes")
            .as_str()
            .expect("chain is a string")
            .to_string()
    }

    #[test]
    fn covers_every_core_chain_exactly_once() {
        let entries = catalog();
        assert_eq!(entries.len(), ALL_CHAINS.len());
        let names: BTreeSet<String> = entries
            .iter()
            .map(|entry| chain_name(&entry.chain))
            .collect();
        assert_eq!(names.len(), ALL_CHAINS.len());
    }

    #[test]
    fn verified_entries_use_https_and_carry_a_probe() {
        for entry in catalog()
            .iter()
            .filter(|entry| entry.status == "verified" || entry.status == "testnet_only")
        {
            let endpoint = entry.endpoint.expect("verified entry has an endpoint");
            assert!(
                endpoint.starts_with("https://"),
                "{} is not https",
                chain_name(&entry.chain)
            );
            assert!(
                entry.probe.is_some(),
                "{} has no probe",
                chain_name(&entry.chain)
            );
            assert_eq!(entry.verified_at, Some(VERIFIED_AT));
        }
    }

    #[test]
    fn unavailable_entries_have_no_endpoint_and_explain_why() {
        for entry in catalog()
            .iter()
            .filter(|entry| entry.status == "unavailable")
        {
            assert!(entry.endpoint.is_none());
            assert!(
                entry.note.is_some(),
                "{} has no note",
                chain_name(&entry.chain)
            );
        }
    }

    #[test]
    fn endpoints_are_unique() {
        let mut seen = BTreeSet::new();
        for entry in catalog() {
            if let Some(endpoint) = entry.endpoint {
                assert!(seen.insert(endpoint), "duplicate endpoint {endpoint}");
            }
        }
    }

    #[test]
    fn evm_solana_and_major_non_evm_chains_are_verified() {
        let entries = catalog();
        for chain in [
            Chain::Ethereum,
            Chain::Base,
            Chain::Arbitrum,
            Chain::Optimism,
            Chain::Polygon,
            Chain::Solana,
            Chain::Aptos,
            Chain::Polkadot,
            Chain::Kusama,
            Chain::CosmosHub,
            Chain::Osmosis,
            Chain::Celestia,
        ] {
            let entry = entries
                .iter()
                .find(|entry| entry.chain == chain)
                .expect("chain is present");
            assert_eq!(entry.status, "verified", "{}", chain_name(&chain));
        }
    }

    #[test]
    fn citrea_is_testnet_only() {
        let entry = catalog()
            .into_iter()
            .find(|entry| entry.chain == Chain::Citrea)
            .expect("citrea is present");
        assert_eq!(entry.status, "testnet_only");
        assert!(entry.note.is_some());
    }

    #[test]
    fn chain_names_follow_the_core_snake_case_contract() {
        assert_eq!(
            serde_json::to_value(Chain::CosmosHub).unwrap(),
            json!("cosmos_hub")
        );
        assert_eq!(
            serde_json::to_value(Chain::MercuryLayer).unwrap(),
            json!("mercury_layer")
        );
    }
}
