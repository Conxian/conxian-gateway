//! Nostr Wallet Connect (NIP-47) Lightning settlement backend.
//!
//! Selected by [`crate::new_lightning_adapter_from_env`] when `NWC_URI` holds a
//! valid `nostr+walletconnect://` URI. When the variable is absent or malformed
//! the adapter keeps the fail-closed production backend, so settlement stays closed
//! until a wallet is configured.

use crate::lightning::{
    InvoiceSettlement, IssuedInvoice, LightningBackend, LightningBackendError,
    LightningSettlementRequest, LightningSettlementResponse,
};
use crate::nostr::NwcConnection;
use async_trait::async_trait;
use nwc::prelude::*;
use std::time::Duration;
use tracing::{debug, warn};

pub struct NwcLightningBackend {
    connection: NwcConnection,
    timeout: Duration,
}

impl NwcLightningBackend {
    pub fn new(connection: NwcConnection) -> Self {
        Self {
            connection,
            timeout: Duration::from_secs(30),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Read the wallet balance in satoshis via NIP-47 `get_balance`.
    ///
    /// NIP-47 reports millisatoshis; sub-satoshi dust is truncated. A relay
    /// error or timeout is returned as an error so callers never treat an
    /// unreadable wallet as a zero balance.
    pub async fn balance_sats(&self) -> Result<u64, LightningBackendError> {
        let client = self.client()?;
        let response =
            tokio::time::timeout(self.timeout, client.get_balance().timeout(self.timeout)).await;
        match response {
            Ok(Ok(balance)) => Ok(balance.balance / 1000),
            Ok(Err(error)) => Err(LightningBackendError::Rejected {
                detail: error.to_string(),
            }),
            Err(_) => Err(LightningBackendError::Unavailable),
        }
    }

    fn client(&self) -> Result<NostrWalletConnect, LightningBackendError> {
        let uri = NostrWalletConnectUri::parse(self.connection.to_uri_string())
            .map_err(|_| LightningBackendError::Unavailable)?;
        Ok(NostrWalletConnect::new(uri))
    }
}

#[async_trait]
impl LightningBackend for NwcLightningBackend {
    fn name(&self) -> &'static str {
        "nwc"
    }

    /// Issue an invoice for the client to pay (server-issues flow). The amount
    /// is bound by the server; the client pays the returned BOLT11.
    async fn create_invoice(
        &self,
        amount_sats: u64,
        expiry_seconds: u64,
        description: &str,
    ) -> Result<IssuedInvoice, LightningBackendError> {
        let client = self.client()?;
        let request = MakeInvoiceRequest {
            // NIP-47 amounts are millisatoshis.
            amount: amount_sats.saturating_mul(1000),
            description: Some(description.to_string()),
            description_hash: None,
            expiry: Some(expiry_seconds),
        };
        let response = tokio::time::timeout(
            self.timeout,
            client.make_invoice(request).timeout(self.timeout),
        )
        .await;
        match response {
            Ok(Ok(invoice)) => Ok(IssuedInvoice {
                bolt11: invoice.invoice,
                payment_hash: invoice.payment_hash.unwrap_or_default(),
            }),
            Ok(Err(e)) => Err(LightningBackendError::Rejected {
                detail: e.to_string(),
            }),
            Err(_) => Err(LightningBackendError::Unavailable),
        }
    }

    /// Verify settlement of a server-issued invoice by payment hash. `settled`
    /// is only true for `TransactionState::Settled`; an unknown/absent state is
    /// reported as not settled so the caller fails closed.
    async fn lookup_invoice(
        &self,
        payment_hash: &str,
    ) -> Result<InvoiceSettlement, LightningBackendError> {
        let client = self.client()?;
        let request = LookupInvoiceRequest {
            payment_hash: Some(payment_hash.to_string()),
            invoice: None,
        };
        let response = tokio::time::timeout(
            self.timeout,
            client.lookup_invoice(request).timeout(self.timeout),
        )
        .await;
        match response {
            Ok(Ok(invoice)) => Ok(InvoiceSettlement {
                settled: matches!(invoice.state, Some(TransactionState::Settled)),
                // NIP-47 reports millisatoshis; convert to sats.
                amount_sats: Some(invoice.amount / 1000),
            }),
            Ok(Err(e)) => Err(LightningBackendError::Rejected {
                detail: e.to_string(),
            }),
            Err(_) => Err(LightningBackendError::Unavailable),
        }
    }

    async fn settle_payment(
        &self,
        request: LightningSettlementRequest,
    ) -> Result<LightningSettlementResponse, LightningBackendError> {
        let client = self.client()?;
        let pay_request = PayInvoiceRequest {
            id: None,
            invoice: request.challenge.clone(),
            amount: None,
        };

        let result = tokio::time::timeout(
            self.timeout,
            client.pay_invoice(pay_request).timeout(self.timeout),
        )
        .await;

        match result {
            Ok(Ok(response)) => {
                // A Lightning preimage is bearer proof of payment. Never emit it
                // to logs, even at debug level; retain only non-secret fee metadata.
                debug!(
                    fees_paid = ?response.fees_paid,
                    "NWC payment settled"
                );
                Ok(LightningSettlementResponse {
                    settled_amount: request.amount,
                    preimage: response.preimage.clone(),
                    proof: format!("nwc:{}", response.preimage),
                })
            }
            Ok(Err(e)) => {
                warn!(error = %e, "NWC payment rejected");
                Err(LightningBackendError::Rejected {
                    detail: e.to_string(),
                })
            }
            Err(_) => {
                warn!("NWC payment timed out");
                Err(LightningBackendError::Unavailable)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Deterministic secp256k1 test vector: scalar 1 and its x-only public key (the
    // curve generator). Synthetic on purpose - no published private key, including
    // the NIP-47 example connection string, appears in this repository.
    const VALID_PUBKEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    const VALID_SECRET: &str = "0000000000000000000000000000000000000000000000000000000000000001";

    fn connection(relay: &str, secret: &str) -> NwcConnection {
        NwcConnection {
            pubkey: VALID_PUBKEY.into(),
            relay: relay.into(),
            secret: secret.into(),
            lud16: None,
            relays: vec![],
        }
    }

    #[test]
    fn valid_uri_builds_client() {
        let backend = NwcLightningBackend::new(connection("wss://relay.damus.io", VALID_SECRET));
        assert!(backend.client().is_ok());
    }

    #[test]
    fn multi_relay_connection_builds_client() {
        // Several relays produce a multi-relay URI the `nwc` client connects to.
        let conn = NwcConnection {
            pubkey: VALID_PUBKEY.into(),
            relay: "wss://relay.damus.io".into(),
            secret: VALID_SECRET.into(),
            lud16: None,
            relays: vec![
                "wss://relay.damus.io".into(),
                "wss://nos.lol".into(),
                "wss://relay.primal.net".into(),
            ],
        };
        let backend = NwcLightningBackend::new(conn);
        assert!(backend.client().is_ok());
        // The rebuilt URI carries every relay.
        let uri = backend.connection.to_uri_string();
        assert!(uri.contains("relay=wss%3A%2F%2Frelay.damus.io"));
        assert!(uri.contains("relay=wss%3A%2F%2Fnos.lol"));
        assert!(uri.contains("relay=wss%3A%2F%2Frelay.primal.net"));
    }

    #[test]
    fn malformed_secret_fails_closed() {
        // `deadbeef` is not a 32-byte hex secret, so URI parsing must reject it.
        let backend = NwcLightningBackend::new(connection("wss://relay.damus.io", "deadbeef"));
        assert!(backend.client().is_err());
    }

    #[tokio::test]
    async fn unreachable_relay_fails_closed() {
        let backend = NwcLightningBackend::new(connection("wss://127.0.0.1:1", VALID_SECRET))
            .with_timeout(Duration::from_millis(150));
        let req = LightningSettlementRequest {
            challenge: "lnbc1...".into(),
            amount: 1000,
            asset: "BTC".into(),
            expiry: u64::MAX,
            proof_refs: vec![],
        };
        assert!(backend.settle_payment(req).await.is_err());
    }
}
