# RPC and chain coverage audit — 2026-12-12

## Question

Does the gateway's RPC/chain coverage match the SDK and Core chain taxonomy, and
what is missing for "more RPC support"?

## Sources checked

| Surface | Source | Chains represented |
| --- | --- | --- |
| Core taxonomy | `lib-conxian-core/src/control_model/trust.rs` (`Chain`, `ALL_CHAINS`) | **50** |
| Core family taxonomy | `ChainFamily` | 16 families |
| Enclave SDK signing | `conxius-enclave-sdk/src/protocol/*`, `sdk.rs` | 26 blockchain modules (bitcoin, stacks, ethereum, solana, rgb, lightning, …) |
| Gateway runtime adapters | `cmd/gateway/src/main.rs` (`multi_chain`) | 8 registered adapters: `liquid`, `rootstock`, `babylon`, `bitvm`, `bitvm3`, `fedimint`, `citrea`, `strata` (Bitcoin/Stacks are separate lanes) |
| Wallet RPC catalog | `conxius-wallet/components/NodeSettings.tsx` (`DEFAULT_RPC_CATALOG`) | **5**: Bitcoin local, mempool.space, Hiro Stacks, Rootstock, Blockstream Liquid |
| Wallet chain type | `conxius-wallet/types.ts` (`BitcoinLayer`) | 29 labels, including Ethereum but not Solana/Base/Arbitrum/Optimism/Polygon |

## Finding

The Core taxonomy is the broadest contract (50 chains). The gateway and wallet
only expose RPC configuration for a small subset. The enclave SDK can sign for
EVM and Solana, but the wallet's RPC catalog has no EVM or Solana entry. This is
the concrete RPC gap the user identified.

There is also a taxonomy divergence to track: the enclave SDK settlement enum
accepts `BSC`, but Core's `Chain` enum does not contain a `Bsc` variant. The
gateway catalog below follows Core's `Chain`, so BSC is intentionally absent
until the two taxonomies are reconciled.

## What was implemented

`internal/api/src/rpc_catalog.rs` adds a static, read-only directory with one
entry per Core `Chain` (`ALL_CHAINS` is the coverage contract):

- `chain` — Core `Chain` (snake_case, e.g. `cosmos_hub`);
- `family` — Core `ChainFamily`;
- `transport` — `json_rpc`, `rest`, `esplora`, or `none`;
- `endpoint` — verified public endpoint, or `null`;
- `probe` — JSON-RPC method/params, or `GET <path>` for REST/Esplora;
- `status` — `verified`, `testnet_only`, or `unavailable`;
- `verified_at` — probe date;
- `note` — why an entry is unavailable or testnet-only.

Exposed at `GET /api/v1/chains/rpc` (public, no auth). It opens no connections,
takes no custody, and makes no production-support claim.

`internal/engine/src/evm_rpc.rs` adds read-only `EvmRpcAdapter` (`eth_blockNumber`)
and `SolanaRpcAdapter` (`getSlot`). `main.rs` registers them for the verified
mainnet EVM chains and Solana through `EVM_RPC_URLS` (JSON `chain -> URL`) and
`SOLANA_RPC_URL`. Transaction preparation and state-proof verification fail
closed. `capabilities.rs` classifies these adapters as `observe` only, so the
manifest does not advertise `prepare` for them.

## Verified public endpoints (probed 2026-12-12)

| Chain | Transport | Endpoint | Observation |
| --- | --- | --- | --- |
| Bitcoin | JSON-RPC | `https://bitcoin-rpc.publicnode.com` | `getblockcount` |
| Liquid | Esplora | `https://blockstream.info/liquid/api` | tip height 4,184,695 (prior pass) |
| Stacks | REST | `https://api.mainnet.hiro.so` | `/v2/info` |
| Rootstock | JSON-RPC | `https://public-node.rsk.co` | `eth_blockNumber` |
| Babylon | REST | `https://babylon-rest.publicnode.com` | testnet tip reachable (prior pass) |
| Ethereum | JSON-RPC | `https://ethereum-rpc.publicnode.com` | height 26,611,930 |
| Base | JSON-RPC | `https://base-rpc.publicnode.com` | height 69,306,994 |
| Arbitrum One | JSON-RPC | `https://arbitrum-one-rpc.publicnode.com` | height 532,574,596 |
| Optimism | JSON-RPC | `https://optimism-rpc.publicnode.com` | height 160,726,498 |
| Polygon | JSON-RPC | `https://polygon-bor-rpc.publicnode.com` | height 98,897,507 |
| BOB | JSON-RPC | `https://rpc.gobob.xyz` | height 42,094,893 |
| Hemi | JSON-RPC | `https://rpc.hemi.network/rpc` | height 5,932,089 |
| Bitlayer | JSON-RPC | `https://rpc.bitlayer.org` | height 28,198,308 |
| Merlin | JSON-RPC | `https://rpc.merlinchain.io` | height 33,625,423 |
| Bsquared | JSON-RPC | `https://rpc.bsquared.network` | height 41,944,018 |
| Citrea | JSON-RPC | `https://rpc.testnet.citrea.xyz` | height 35,126,303 — **testnet only** |
| Solana | JSON-RPC | `https://api.mainnet-beta.solana.com` | slot 480,480,571 |
| Aptos | REST | `https://fullnode.mainnet.aptoslabs.com/v1` | ledger version 8,472,558,339 |
| Polkadot | JSON-RPC | `https://polkadot-rpc.publicnode.com` | `chain_getHeader` |
| Kusama | JSON-RPC | `https://kusama-rpc.publicnode.com` | `chain_getHeader` |
| Cosmos Hub | REST | `https://cosmos-rest.publicnode.com` | latest block |
| Osmosis | REST | `https://osmosis-rest.publicnode.com` | latest block |
| Celestia | REST | `https://celestia-rest.publicnode.com` | latest block |

## Probed and rejected

| Chain | Candidate | Result |
| --- | --- | --- |
| Botanix | `https://rpc.botanixlabs.com` | timed out / HTTP 522 on 2026-12-12 |
| Starknet | `https://starknet-mainnet.public.blastapi.io` | Blast endpoint discontinued |
| Starknet | `https://rpc.starknet.lava.build` | endpoint discontinued |
| Sui | `https://fullnode.mainnet.sui.io:443` | public JSON-RPC method not found (gRPC only) |
| Mezo | `https://rpc.mezo.org` | DNS did not resolve |

These are reported `unavailable` with a note, not silently omitted.

## Remaining gaps

1. The wallet's `DEFAULT_RPC_CATALOG` still has five entries. It should consume
   `GET /api/v1/chains/rpc` or be regenerated from the same source.
2. `BSC` is in the enclave SDK settlement enum but not Core `Chain`; reconcile
   the two taxonomies before advertising BSC (Conxian/lib-conxian-core#722).
3. Chains with no verified public endpoint need operator-supplied private
   endpoints (Botanix, Starknet, Sui, Mezo, and the long tail).
4. The EVM/Solana adapters observe height/slot only. Signing, transaction
   preparation, and state-proof verification stay fail-closed until a real
   signer and light client exist.

## Verification

```
cargo test -p conxian_api --lib rpc_catalog
cargo test -p conxian_api --lib capabilities
cargo test -p conxian_engine --lib evm_rpc
cargo test -p gateway --bin gateway config::tests
cargo test -p conxian_api --lib
cargo clippy -p conxian_api -p conxian_engine --all-targets -- -D warnings
```

All 332 API tests pass (7 catalog, 13 capability), plus 6 EVM/Solana adapter
tests and 29 config tests.
