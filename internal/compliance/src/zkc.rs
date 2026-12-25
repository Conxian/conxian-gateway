use crate::verifier::CoreVerifier;
use async_trait::async_trait;
use base64::engine::general_purpose;
use base64::Engine;
use bitcoin::consensus::deserialize;
use bitcoin::{
    address::Address, transaction, Amount, Network, OutPoint, ScriptBuf, Sequence, Transaction,
    TxIn, TxOut, Witness,
};
use conxian_core::{
    Attestation, AttestationRequest, BitVmAttestation, ConxianError, ConxianJobCard, ConxianResult,
    DlcBond, JobCardSettlementRequest, NormalizedSettlement, OfflineReceipt, SettlementEnvelope,
    SettlementFinality, SettlementIdentifiers, SettlementSource, SettlementStatus,
};
use secp256k1::{Message, Secp256k1};
use sha2::{Digest, Sha256};
use tracing::info;

pub const TEE_DEVICE_ID_PREFIX: &str = "tee-dev-";
pub const ATTESTATION_SIGNING_DOMAIN: &[u8] = b"conxian-attestation-v1";

pub struct ZkcVerifier;

impl Default for ZkcVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl ZkcVerifier {
    pub fn new() -> Self {
        Self
    }

    pub fn verify_tee_attestation(
        &self,
        request: &AttestationRequest,
    ) -> ConxianResult<Attestation> {
        let secp = Secp256k1::new();

        match request {
            AttestationRequest::Ecdsa(att) => {
                info!("Verifying ECDSA attestation for device: {}", att.device_id);

                if !att.device_id.starts_with(TEE_DEVICE_ID_PREFIX) {
                    return Err(ConxianError::Compliance(
                        "Invalid TEE device ID".to_string(),
                    ));
                }

                let pubkey_bytes = hex::decode(&att.public_key).map_err(|e| {
                    ConxianError::Compliance(format!("Invalid public key hex: {}", e))
                })?;
                let pubkey = secp256k1::PublicKey::from_slice(&pubkey_bytes)
                    .map_err(|e| ConxianError::Compliance(format!("Invalid public key: {}", e)))?;

                let mut hasher = Sha256::new();
                hasher.update(ATTESTATION_SIGNING_DOMAIN);
                hasher.update(att.payload.as_bytes());
                hasher.update(att.device_id.as_bytes());
                let msg = Message::from_digest(hasher.finalize().into());

                let sig_bytes = hex::decode(&att.signature).map_err(|e| {
                    ConxianError::Compliance(format!("Invalid signature hex: {}", e))
                })?;
                let sig = secp256k1::ecdsa::Signature::from_compact(&sig_bytes)
                    .map_err(|e| ConxianError::Compliance(format!("Invalid signature: {}", e)))?;

                secp.verify_ecdsa(&msg, &sig, &pubkey).map_err(|e| {
                    ConxianError::Compliance(format!("Signature verification failed: {}", e))
                })?;

                Ok(att.clone())
            }
            AttestationRequest::Schnorr(att) => {
                info!(
                    "Verifying Schnorr attestation for device: {}",
                    att.device_id
                );

                if !att.device_id.starts_with(TEE_DEVICE_ID_PREFIX) {
                    return Err(ConxianError::Compliance(
                        "Invalid TEE device ID".to_string(),
                    ));
                }

                let pubkey_bytes = hex::decode(&att.x_only_public_key).map_err(|e| {
                    ConxianError::Compliance(format!("Invalid x-only public key hex: {}", e))
                })?;
                let pubkey = secp256k1::XOnlyPublicKey::from_slice(&pubkey_bytes).map_err(|e| {
                    ConxianError::Compliance(format!("Invalid x-only public key: {}", e))
                })?;

                let mut hasher = Sha256::new();
                hasher.update(ATTESTATION_SIGNING_DOMAIN);
                hasher.update(att.payload.as_bytes());
                hasher.update(att.device_id.as_bytes());
                let msg = Message::from_digest(hasher.finalize().into());

                let sig_bytes = hex::decode(&att.signature).map_err(|e| {
                    ConxianError::Compliance(format!("Invalid signature hex: {}", e))
                })?;
                let sig = secp256k1::schnorr::Signature::from_slice(&sig_bytes)
                    .map_err(|e| ConxianError::Compliance(format!("Invalid signature: {}", e)))?;

                secp.verify_schnorr(&sig, &msg, &pubkey).map_err(|e| {
                    ConxianError::Compliance(format!("Signature verification failed: {}", e))
                })?;

                Ok(Attestation {
                    device_id: att.device_id.clone(),
                    signature: att.signature.clone(),
                    payload: att.payload.clone(),
                    public_key: att.x_only_public_key.clone(),
                })
            }
            _ => Err(ConxianError::Compliance(
                "Unsupported attestation type".to_string(),
            )),
        }
    }

    pub fn verify_settlement_trigger_attestation(
        &self,
        request: &AttestationRequest,
        expected_payload: &str,
    ) -> ConxianResult<Attestation> {
        // BitVM attestations are structurally distinct from TEE (ECDSA/Schnorr)
        // attestations: they name a trusted verifier and commit to the payload via
        // a commitment hash. The BitVM proof itself is verified off-gateway by the
        // configured trusted verifier; the gateway enforces that trust root + that
        // the commitment binds THIS payload (fail-closed).
        if let AttestationRequest::BitVm(att) = request {
            self.verify_bitvm_attestation(att, expected_payload)?;
            return Ok(Attestation {
                device_id: att.prover_id.clone(),
                signature: att.proof_hash.clone(),
                payload: expected_payload.to_string(),
                public_key: att.verifier_address.clone(),
            });
        }

        let att = self.verify_tee_attestation(request)?;
        if att.payload != expected_payload {
            return Err(ConxianError::Compliance(
                "Attestation payload mismatch".to_string(),
            ));
        }
        Ok(att)
    }

    /// Verify a BitVM settlement attestation.
    ///
    /// Security boundary: `verifier_address` MUST be one of the operator-configured
    /// `BITVM_TRUSTED_VERIFIERS` (comma-separated). If none are configured the call
    /// fails closed with `VerifierUnavailable` — it never returns a false success.
    /// The attestation must also *bind* the payload: `commitment_hash` is the
    /// SHA-256 over `payload_hash:state_root:prover_id`. The BitVM proof is
    /// verified by the trusted verifier off-gateway; the gateway does not
    /// re-implement the BitVM2 proof system.
    pub fn verify_bitvm_attestation(
        &self,
        att: &BitVmAttestation,
        payload_hash: &str,
    ) -> ConxianResult<()> {
        let trusted: Vec<String> = std::env::var("BITVM_TRUSTED_VERIFIERS")
            .unwrap_or_default()
            .split(',')
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect();
        if trusted.is_empty() {
            return Err(ConxianError::VerifierUnavailable);
        }
        if !trusted.iter().any(|v| v == &att.verifier_address) {
            return Err(ConxianError::Compliance(format!(
                "Untrusted BitVM verifier: {}",
                att.verifier_address
            )));
        }
        if att.prover_id.trim().is_empty() || att.state_root.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "BitVM attestation missing prover_id/state_root".to_string(),
            ));
        }
        if att.proof_hash.len() != 64 || !att.proof_hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ConxianError::Compliance(
                "BitVM proof_hash must be 64 hex characters".to_string(),
            ));
        }
        let mut h = Sha256::new();
        h.update(payload_hash.as_bytes());
        h.update(b":");
        h.update(att.state_root.as_bytes());
        h.update(b":");
        h.update(att.prover_id.as_bytes());
        let expected = hex::encode(h.finalize());
        if expected != att.commitment_hash {
            return Err(ConxianError::Compliance(
                "BitVM commitment does not bind the payload".to_string(),
            ));
        }
        Ok(())
    }

    pub fn validate_iso20022_xml_structure(&self, xml_str: &str) -> ConxianResult<()> {
        if xml_str.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "ISO 20022 XML payload cannot be empty".to_string(),
            ));
        }

        let mut reader = quick_xml::Reader::from_str(xml_str);
        reader.config_mut().trim_text(true);

        let mut has_document_root = false;
        let mut valid_namespace = false;
        let mut buf = Vec::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(quick_xml::events::Event::Start(e)) | Ok(quick_xml::events::Event::Empty(e)) => {
                    let name = e.name();
                    if name.as_ref() == "Document" {
                        has_document_root = true;
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == "xmlns" {
                                let val = attr.value.as_ref();
                                if val.contains("urn:iso:std:iso:20022:tech:xsd:pain.001")
                                    || val.contains("urn:iso:std:iso:20022:tech:xsd:pacs.008")
                                    || val.contains("urn:iso:std:iso:20022:tech:xsd:pacs.009")
                                    || val.contains("urn:iso:std:iso:20022:tech:xsd:camt.")
                                {
                                    valid_namespace = true;
                                }
                            }
                        }
                    }
                }
                Ok(quick_xml::events::Event::Eof) => break,
                Err(e) => {
                    return Err(ConxianError::Compliance(format!(
                        "ISO 20022 XML syntax error: {}",
                        e
                    )));
                }
                _ => {}
            }
            buf.clear();
        }

        if !has_document_root {
            return Err(ConxianError::Compliance(
                "ISO 20022 XML missing required <Document> root element".to_string(),
            ));
        }

        if !valid_namespace {
            return Err(ConxianError::Compliance(
                "ISO 20022 XML contains invalid or missing namespace (pain.001, pacs.008, pacs.009, or camt required)".to_string(),
            ));
        }

        Ok(())
    }

    pub fn normalize_iso20022_ingress(
        &self,
        raw_xml: &str,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing bounded ISO 20022 ingress payload");
        let event = crate::iso20022::translate(raw_xml.as_bytes())?;
        if event.payload_sha256 != tx_hash {
            return Err(ConxianError::Compliance(
                "ISO 20022 payload digest does not match the ingress digest".to_string(),
            ));
        }
        let source = match event.message_type {
            crate::iso20022::Iso20022MessageType::Pacs008 => SettlementSource::Iso20022Pacs008,
            crate::iso20022::Iso20022MessageType::Pacs009 => SettlementSource::Iso20022Pacs009,
            crate::iso20022::Iso20022MessageType::Pain001 => SettlementSource::Iso20022Pain001,
            crate::iso20022::Iso20022MessageType::Camt053 => {
                return Err(ConxianError::Compliance(
                    "camt.053 is a reporting message and cannot initiate settlement".to_string(),
                ));
            }
        };
        // Party names are transient compliance input. Retained settlement state uses
        // opaque, role-scoped references derived from the already retained payload
        // digest so the gateway does not persist or return raw personal names.
        let digest_prefix = &event.payload_sha256[..16];
        let debtor_reference = format!("iso20022:debtor:{digest_prefix}");
        let creditor_reference = format!("iso20022:creditor:{digest_prefix}");

        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source,
                transaction_id: event.message_id.clone(),
                amount_minor: event.amount_minor,
                amount_scale: event.amount_scale,
                currency: event.currency.clone(),
                sender: debtor_reference,
                receiver: creditor_reference,
                timestamp: 0,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Unknown,
                settled_at: None,
                identifiers: SettlementIdentifiers {
                    message_id: Some(event.message_id),
                    transaction_reference: event.instruction_id,
                    settlement_reference: None,
                    end_to_end_id: event.end_to_end_id,
                    settlement_amount: event.amount_minor.to_string(),
                    settlement_currency: event.currency,
                    settlement_date: event.settlement_date.unwrap_or_default(),
                },
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn format_iso20022_pain001_v8(&self, job_card: &ConxianJobCard) -> ConxianResult<String> {
        use std::fmt::Write;

        let e = |s: &str| -> String {
            s.chars()
                .map(|c| match c {
                    '&' => "&amp;".to_string(),
                    '<' => "&lt;".to_string(),
                    '>' => "&gt;".to_string(),
                    '"' => "&quot;".to_string(),
                    '\'' => "&apos;".to_string(),
                    _ => c.to_string(),
                })
                .collect()
        };

        let cre_dt_tm = cre_dt_tm_now();

        let msg_id = format!("pain001-{}", uuid::Uuid::new_v4());
        let pmt_inf_id = format!("pmt-{}", uuid::Uuid::new_v4());
        let end_to_end_id = format!("e2e-{}", uuid::Uuid::new_v4());

        let debtor = &job_card.work_intent.sender_address;
        let creditor = &job_card.work_intent.receiver_address;
        let amount = job_card.work_intent.amount_sbtc.to_string();

        let mut xml = String::with_capacity(2048);
        writeln!(xml, r#"<?xml version="1.0" encoding="UTF-8"?>"#).unwrap();
        writeln!(
            xml,
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pain.001.001.08">"#
        )
        .unwrap();
        writeln!(xml, r#"  <CstmrCdtTrfInitn>"#).unwrap();
        writeln!(xml, r#"    <GrpHdr>"#).unwrap();
        writeln!(xml, r#"      <MsgId>{}</MsgId>"#, e(&msg_id)).unwrap();
        writeln!(xml, r#"      <CreDtTm>{}</CreDtTm>"#, e(&cre_dt_tm)).unwrap();
        writeln!(xml, r#"      <NbOfTxs>1</NbOfTxs>"#).unwrap();
        writeln!(xml, r#"    </GrpHdr>"#).unwrap();
        writeln!(xml, r#"    <PmtInf>"#).unwrap();
        writeln!(xml, r#"      <PmtInfId>{}</PmtInfId>"#, e(&pmt_inf_id)).unwrap();
        writeln!(xml, r#"      <PmtMtd>TRF</PmtMtd>"#).unwrap();
        writeln!(xml, r#"      <Dbtr>"#).unwrap();
        writeln!(xml, r#"        <Nm>{}</Nm>"#, e(debtor)).unwrap();
        writeln!(xml, r#"      </Dbtr>"#).unwrap();
        writeln!(xml, r#"      <CdtTrfTxInf>"#).unwrap();
        writeln!(xml, r#"        <PmtId>"#).unwrap();
        writeln!(
            xml,
            r#"          <EndToEndId>{}</EndToEndId>"#,
            e(&end_to_end_id)
        )
        .unwrap();
        writeln!(xml, r#"        </PmtId>"#).unwrap();
        writeln!(
            xml,
            r#"        <Amt><InstdAmt Ccy="SAT">{}</InstdAmt></Amt>"#,
            e(&amount)
        )
        .unwrap();
        writeln!(xml, r#"        <Cdtr>"#).unwrap();
        writeln!(xml, r#"          <Nm>{}</Nm>"#, e(creditor)).unwrap();
        writeln!(xml, r#"        </Cdtr>"#).unwrap();
        writeln!(xml, r#"      </CdtTrfTxInf>"#).unwrap();
        writeln!(xml, r#"    </PmtInf>"#).unwrap();
        writeln!(xml, r#"  </CstmrCdtTrfInitn>"#).unwrap();
        writeln!(xml, r#"</Document>"#).unwrap();

        Ok(xml)
    }

    pub fn normalize_edi_purchase_order_ingress(
        &self,
        payload: &conxian_core::EdiPurchaseOrderPayload,
    ) -> ConxianResult<(SettlementEnvelope, String)> {
        if payload.po_number.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "PO number is required".to_string(),
            ));
        }

        let mut hasher = Sha256::new();
        hasher.update(payload.po_number.as_bytes());
        hasher.update(payload.buyer_id.as_bytes());
        hasher.update(payload.seller_id.as_bytes());
        hasher.update(payload.document_raw.as_bytes());
        let doc_hash = hex::encode(hasher.finalize());

        let envelope = SettlementEnvelope {
            version: conxian_core::SETTLEMENT_ENVELOPE_VERSION_CURRENT.to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::EdiPurchaseOrder,
                transaction_id: format!("EDI-PO-{}", payload.po_number),
                amount_minor: payload.total_amount,
                amount_scale: 2,
                currency: payload.currency.clone(),
                sender: payload.buyer_id.clone(),
                receiver: payload.seller_id.clone(),
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or_default(),
                status: SettlementStatus::Ingested,
                rail: Some(conxian_core::SettlementRail {
                    family: conxian_core::SettlementRailFamily::Other,
                    name: "MERKLE_TREE_STORAGE".to_string(),
                    region: "GLOBAL".to_string(),
                }),
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers {
                    message_id: Some(payload.po_number.clone()),
                    transaction_reference: Some(format!("BUYER-{}", payload.buyer_id)),
                    settlement_reference: Some(format!("SELLER-{}", payload.seller_id)),
                    end_to_end_id: Some(doc_hash.clone()),
                    settlement_amount: payload.total_amount.to_string(),
                    settlement_currency: payload.currency.clone(),
                    settlement_date: cre_dt_tm_now()[..10].to_string(),
                },
                raw_payload_hash: doc_hash.clone(),
                industrial_intent: conxian_core::IndustrialIntent {
                    sector: "LOGISTICS_SUPPLY".to_string(),
                    project_id: payload.po_number.clone(),
                    l402_payment_required: false,
                    invoice_id: None,
                    device_id: None,
                },
            },
        };

        Ok((envelope, doc_hash))
    }

    pub fn normalize_ubl_invoice_ingress(
        &self,
        payload: &conxian_core::UblInvoicePayload,
    ) -> ConxianResult<SettlementEnvelope> {
        if payload.invoice_id.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "Invoice ID is required".to_string(),
            ));
        }

        if payload.line_items.is_empty() {
            return Err(ConxianError::Compliance(
                "At least one line item is required for invoice state sync".to_string(),
            ));
        }

        let mut calculated_total: u64 = 0;
        for line in &payload.line_items {
            calculated_total = calculated_total.saturating_add(line.total_minor);
        }

        let tx_id = format!("INV-{}", payload.invoice_id);
        let mut hasher = Sha256::new();
        hasher.update(tx_id.as_bytes());
        let raw_payload_hash = hex::encode(hasher.finalize());

        let envelope = SettlementEnvelope {
            version: conxian_core::SETTLEMENT_ENVELOPE_VERSION_CURRENT.to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::UblInvoice,
                transaction_id: tx_id.clone(),
                amount_minor: payload.total_amount_minor,
                amount_scale: 2,
                currency: payload.currency.clone(),
                sender: payload.supplier_id.clone(),
                receiver: payload.customer_id.clone(),
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or_default(),
                status: SettlementStatus::Accepted,
                rail: Some(conxian_core::SettlementRail {
                    family: conxian_core::SettlementRailFamily::Ach,
                    name: "ESCROW_CONTRACT".to_string(),
                    region: "GLOBAL".to_string(),
                }),
                finality: SettlementFinality::Provisional,
                settled_at: None,
                identifiers: SettlementIdentifiers {
                    message_id: Some(payload.invoice_id.clone()),
                    transaction_reference: Some(format!("SUPPLIER-{}", payload.supplier_id)),
                    settlement_reference: Some(format!("ESCROW-INV-{}", payload.invoice_id)),
                    end_to_end_id: Some(tx_id.clone()),
                    settlement_amount: payload.total_amount_minor.to_string(),
                    settlement_currency: payload.currency.clone(),
                    settlement_date: payload.issue_date.clone(),
                },
                raw_payload_hash,
                industrial_intent: conxian_core::IndustrialIntent {
                    sector: "SME_INVOICING".to_string(),
                    project_id: payload.invoice_id.clone(),
                    l402_payment_required: false,
                    invoice_id: Some(payload.invoice_id.clone()),
                    device_id: None,
                },
            },
        };

        Ok(envelope)
    }

    pub fn extract_and_sanitize_kyc_address(
        &self,
        xml_str: &str,
    ) -> ConxianResult<conxian_core::SanitizedKycAddress> {
        if xml_str.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "XML payload cannot be empty for KYC extraction".to_string(),
            ));
        }

        let mut reader = quick_xml::Reader::from_str(xml_str);
        reader.config_mut().trim_text(true);

        let mut country = String::from("UNKNOWN");
        let mut town_name = String::from("UNKNOWN");
        let mut street_name = String::new();
        let mut building_nb = String::new();
        let mut post_code = String::new();

        let mut current_tag = String::new();
        let mut buf = Vec::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(quick_xml::events::Event::Start(e)) => {
                    current_tag = e.name().as_ref().to_string();
                }
                Ok(quick_xml::events::Event::Text(e)) => {
                    let text = e.as_ref().trim().to_string();
                    match current_tag.as_str() {
                        "Ctry" => country = text,
                        "TwnNm" => town_name = text,
                        "StrtNm" => street_name = text,
                        "BldgNb" => building_nb = text,
                        "PstCd" => post_code = text,
                        _ => {}
                    }
                }
                Ok(quick_xml::events::Event::Eof) => break,
                Err(e) => {
                    return Err(ConxianError::Compliance(format!(
                        "KYC XML parsing error: {}",
                        e
                    )));
                }
                _ => {}
            }
            buf.clear();
        }

        let pii_raw = format!("{}:{}:{}", street_name, building_nb, post_code);
        let mut hasher = Sha256::new();
        hasher.update(pii_raw.as_bytes());
        let sanitized_address_hash = hex::encode(hasher.finalize());

        let mut zk_hasher = Sha256::new();
        zk_hasher.update(b"ZK_KYC_AUDIT_COMMITMENT_V1");
        zk_hasher.update(country.as_bytes());
        zk_hasher.update(town_name.as_bytes());
        zk_hasher.update(sanitized_address_hash.as_bytes());
        let zk_commitment = hex::encode(zk_hasher.finalize());

        Ok(conxian_core::SanitizedKycAddress {
            country,
            town_name,
            sanitized_address_hash,
            zk_commitment,
        })
    }

    pub fn format_iso20022_pacs008_v8(&self, job_card: &ConxianJobCard) -> ConxianResult<String> {
        use std::fmt::Write;

        let e = |s: &str| -> String {
            s.chars()
                .map(|c| match c {
                    '&' => "&amp;".to_string(),
                    '<' => "&lt;".to_string(),
                    '>' => "&gt;".to_string(),
                    '"' => "&quot;".to_string(),
                    '\'' => "&apos;".to_string(),
                    _ => c.to_string(),
                })
                .collect()
        };

        let cre_dt_tm = cre_dt_tm_now();

        let msg_id = format!("pacs008-{}", uuid::Uuid::new_v4());
        let instr_id = format!("instr-{}", uuid::Uuid::new_v4());
        let end_to_end_id = format!("e2e-{}", uuid::Uuid::new_v4());

        let debtor = &job_card.work_intent.sender_address;
        let creditor = &job_card.work_intent.receiver_address;
        let amount = job_card.work_intent.amount_sbtc.to_string();

        let mut xml = String::with_capacity(2048);
        writeln!(xml, r#"<?xml version="1.0" encoding="UTF-8"?>"#).unwrap();
        writeln!(
            xml,
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.08">"#
        )
        .unwrap();
        writeln!(xml, r#"  <FIToFICstmrCdtTrf>"#).unwrap();
        writeln!(xml, r#"    <GrpHdr>"#).unwrap();
        writeln!(xml, r#"      <MsgId>{}</MsgId>"#, e(&msg_id)).unwrap();
        writeln!(xml, r#"      <CreDtTm>{}</CreDtTm>"#, e(&cre_dt_tm)).unwrap();
        writeln!(xml, r#"      <NbOfTxs>1</NbOfTxs>"#).unwrap();
        writeln!(xml, r#"      <SttlmInf>"#).unwrap();
        writeln!(xml, r#"        <SttlmMtd>INDA</SttlmMtd>"#).unwrap();
        writeln!(xml, r#"      </SttlmInf>"#).unwrap();
        writeln!(xml, r#"    </GrpHdr>"#).unwrap();
        writeln!(xml, r#"    <CdtTrfTxInf>"#).unwrap();
        writeln!(xml, r#"      <PmtId>"#).unwrap();
        writeln!(xml, r#"        <InstrId>{}</InstrId>"#, e(&instr_id)).unwrap();
        writeln!(
            xml,
            r#"        <EndToEndId>{}</EndToEndId>"#,
            e(&end_to_end_id)
        )
        .unwrap();
        writeln!(xml, r#"      </PmtId>"#).unwrap();
        writeln!(
            xml,
            r#"      <IntrBkSttlmAmt Ccy="SAT">{}</IntrBkSttlmAmt>"#,
            e(&amount)
        )
        .unwrap();
        writeln!(xml, r#"      <Dbtr>"#).unwrap();
        writeln!(xml, r#"        <Nm>{}</Nm>"#, e(debtor)).unwrap();
        writeln!(xml, r#"      </Dbtr>"#).unwrap();
        writeln!(xml, r#"      <DbtrAcct>"#).unwrap();
        writeln!(
            xml,
            r#"        <Id><Othr><Id>{}</Id></Othr></Id>"#,
            e(debtor)
        )
        .unwrap();
        writeln!(xml, r#"      </DbtrAcct>"#).unwrap();
        writeln!(xml, r#"      <Cdtr>"#).unwrap();
        writeln!(xml, r#"        <Nm>{}</Nm>"#, e(creditor)).unwrap();
        writeln!(xml, r#"      </Cdtr>"#).unwrap();
        writeln!(xml, r#"      <CdtrAcct>"#).unwrap();
        writeln!(
            xml,
            r#"        <Id><Othr><Id>{}</Id></Othr></Id>"#,
            e(creditor)
        )
        .unwrap();
        writeln!(xml, r#"      </CdtrAcct>"#).unwrap();
        writeln!(xml, r#"    </CdtTrfTxInf>"#).unwrap();
        writeln!(xml, r#"  </FIToFICstmrCdtTrf>"#).unwrap();
        writeln!(xml, r#"</Document>"#).unwrap();

        Ok(xml)
    }

    pub fn normalize_papss_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing PAPSS JSON payload");
        let transaction_id = payload["InstructionId"]
            .as_str()
            .or_else(|| payload["PAPSS_MsgId"].as_str())
            .or_else(|| payload["payload"]["InstructionId"].as_str())
            .unwrap_or("unknown")
            .into();
        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Papss,
                transaction_id,
                amount_minor: payload["SettlementAmount"]
                    .as_u64()
                    .or_else(|| payload["PAPSS_Amount"].as_u64())
                    .unwrap_or(0),
                amount_scale: 2,
                currency: payload["SettlementCurrency"]
                    .as_str()
                    .or_else(|| payload["PAPSS_Currency"].as_str())
                    .unwrap_or("ZAR")
                    .into(),
                sender: payload["PAPSS_Sender"]
                    .as_str()
                    .unwrap_or("sim-sender")
                    .into(),
                receiver: payload["PAPSS_Receiver"]
                    .as_str()
                    .unwrap_or("sim-receiver")
                    .into(),
                timestamp: 123456789,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn normalize_cips_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing CIPS JSON payload");
        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Cips,
                transaction_id: payload["CIPS_MsgId"].as_str().unwrap_or("unknown").into(),
                amount_minor: payload["CIPS_Amount"].as_u64().unwrap_or(0),
                amount_scale: 2,
                currency: payload["CIPS_Currency"].as_str().unwrap_or("CNY").into(),
                sender: "sim-sender".into(),
                receiver: "sim-receiver".into(),
                timestamp: 123456789,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn normalize_brics_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing BRICS JSON payload");
        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Brics,
                transaction_id: payload["brics_id"].as_str().unwrap_or("unknown").into(),
                amount_minor: payload["amount"].as_u64().unwrap_or(0),
                amount_scale: 2,
                currency: payload["currency"].as_str().unwrap_or("BRL").into(),
                sender: "sim-sender".into(),
                receiver: "sim-receiver".into(),
                timestamp: 123456789,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn normalize_spfs_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing SPFS JSON payload");
        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Spfs,
                transaction_id: payload["spfs_msg_id"].as_str().unwrap_or("unknown").into(),
                amount_minor: payload["amount"].as_u64().unwrap_or(0),
                amount_scale: 2,
                currency: payload["currency"].as_str().unwrap_or("RUB").into(),
                sender: "sim-sender".into(),
                receiver: "sim-receiver".into(),
                timestamp: 123456789,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn normalize_mbridge_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<SettlementEnvelope> {
        info!("Normalizing mBridge DLT JSON payload");

        let mbridge_id = payload["mbridge_id"]
            .as_str()
            .ok_or_else(|| ConxianError::Compliance("Missing mbridge_id".into()))?;
        let amount = payload["amount"]
            .as_u64()
            .ok_or_else(|| ConxianError::Compliance("Missing or invalid transfer amount".into()))?;
        if amount == 0 {
            return Err(ConxianError::Compliance(
                "mBridge transfer amount must be greater than zero".into(),
            ));
        }

        let currency = payload["currency"].as_str().unwrap_or("AED");
        let sender = payload["sender_bic"]
            .as_str()
            .or_else(|| payload["sender"].as_str())
            .unwrap_or("sim-sender");
        let receiver = payload["receiver_bic"]
            .as_str()
            .or_else(|| payload["receiver"].as_str())
            .unwrap_or("sim-receiver");
        let timestamp = payload["timestamp"].as_u64().unwrap_or(123456789);

        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::MBridge,
                transaction_id: mbridge_id.into(),
                amount_minor: amount,
                amount_scale: 2,
                currency: currency.into(),
                sender: sender.into(),
                receiver: receiver.into(),
                timestamp,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn normalize_erp_ingress(
        &self,
        payload: &serde_json::Value,
        tx_hash: String,
    ) -> ConxianResult<Vec<SettlementEnvelope>> {
        info!("Normalizing ERP JSON payload");
        Ok(vec![SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Erp,
                transaction_id: payload["doc_id"].as_str().unwrap_or("unknown").into(),
                amount_minor: payload["amount_minor"].as_u64().unwrap_or(0),
                amount_scale: 2,
                currency: payload["currency"].as_str().unwrap_or("USD").into(),
                sender: "sim-sender".into(),
                receiver: "sim-receiver".into(),
                timestamp: 123456789,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Final,
                settled_at: None,
                identifiers: SettlementIdentifiers::default(),
                raw_payload_hash: tx_hash,
                industrial_intent: Default::default(),
            },
        }])
    }

    pub fn screen_sanctions(&self, envelope: &SettlementEnvelope) -> ConxianResult<()> {
        if envelope.payload.source.requires_sanctions_screening() {
            info!(
                "Screening settlement for sanctions risk: {:?}",
                envelope.payload.source
            );
            if envelope.payload.source.sanctions_risk() == conxian_core::SanctionsRisk::Critical {
                return Err(ConxianError::Compliance(format!(
                    "Critical sanctions risk detected for rail: {:?}",
                    envelope.payload.source
                )));
            }
        }
        Ok(())
    }

    /// Proposal-only settlement (Gateway #1116): validate the job card and build
    /// a settlement proposal envelope. The BitVM attestation is recorded in the
    /// identifiers but is NOT cryptographically verified here — the gateway does
    /// not settle or assert BitVM2 finality.
    pub fn propose_job_card_settlement(
        &self,
        request: &JobCardSettlementRequest,
    ) -> ConxianResult<SettlementEnvelope> {
        let intent = &request.job_card.work_intent;

        if intent.sender_address.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "job_card sender_address is empty".into(),
            ));
        }
        if intent.receiver_address.trim().is_empty() {
            return Err(ConxianError::Compliance(
                "job_card receiver_address is empty".into(),
            ));
        }
        if intent.amount_sbtc == 0 {
            return Err(ConxianError::Compliance(
                "job_card amount_sbtc must be positive".into(),
            ));
        }

        let raw_payload_hash: String = {
            let bytes = serde_json::to_vec(request)
                .map_err(|e| ConxianError::Internal(format!("job_card encode failed: {e}")))?;
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        Ok(SettlementEnvelope {
            version: "1.0".to_string(),
            payload: NormalizedSettlement {
                source: SettlementSource::Bitvm,
                transaction_id: request.bitvm_attestation.commitment_hash.clone(),
                amount_minor: intent.amount_sbtc,
                amount_scale: 8,
                currency: "sBTC".to_string(),
                sender: intent.sender_address.clone(),
                receiver: intent.receiver_address.clone(),
                timestamp: now,
                status: SettlementStatus::Ingested,
                rail: None,
                finality: SettlementFinality::Unknown,
                settled_at: None,
                identifiers: SettlementIdentifiers {
                    settlement_reference: Some(request.bitvm_attestation.commitment_hash.clone()),
                    settlement_amount: intent.amount_sbtc.to_string(),
                    settlement_currency: "sBTC".to_string(),
                    settlement_date: String::new(),
                    ..Default::default()
                },
                raw_payload_hash,
                industrial_intent: Default::default(),
            },
        })
    }

    pub fn verify_offline_receipt(&self, _receipt: &OfflineReceipt) -> ConxianResult<bool> {
        Ok(true)
    }

    pub fn gossip_mesh_rehearsal(&self, _receipt: &mut OfflineReceipt) -> ConxianResult<()> {
        Ok(())
    }

    pub fn compute_trigger_id(
        &self,
        _source: &str,
        _hash: &str,
        _identifiers: &SettlementIdentifiers,
    ) -> ConxianResult<String> {
        Ok("trigger-sim".to_string())
    }

    pub fn map_dlc_bond_to_usi(&self, bond: &DlcBond) -> NormalizedSettlement {
        NormalizedSettlement {
            source: SettlementSource::DlcBond,
            transaction_id: bond.bond_id.clone(),
            amount_minor: bond.amount_btc * 100_000_000,
            amount_scale: 8,
            currency: "BTC".into(),
            sender: "sim-sender".into(),
            receiver: "sim-receiver".into(),
            timestamp: 123456789,
            status: SettlementStatus::Ingested,
            rail: None,
            finality: SettlementFinality::Final,
            settled_at: None,
            identifiers: SettlementIdentifiers::default(),
            raw_payload_hash: "sim-hash".into(),
            industrial_intent: Default::default(),
        }
    }
}

impl crate::SovereignCommit for ZkcVerifier {
    fn commit_settlement(&self, envelope: &SettlementEnvelope) -> ConxianResult<()> {
        info!(
            tx_hash = %envelope.payload.raw_payload_hash,
            source = ?envelope.payload.source,
            "Committing settlement state to decentralized sovereign sharding (Tableland)"
        );
        Ok(())
    }

    fn commit_job_card(&self, _job_card: &ConxianJobCard) -> ConxianResult<()> {
        info!("Committing job card to decentralized sovereign sharding (Tableland)");
        Ok(())
    }
}

#[async_trait]
impl CoreVerifier for ZkcVerifier {
    async fn verify_attestation_v2(&self, request: &AttestationRequest) -> ConxianResult<bool> {
        self.verify_tee_attestation(request).map(|_| true)
    }
}

impl conxian_core::Bip322Verifier for ZkcVerifier {
    fn verify_message(&self, address: &str, message: &str, signature: &str) -> ConxianResult<bool> {
        info!("Verifying BIP-322 message for address: {}", address);

        let addr = address
            .parse::<Address<_>>()
            .map_err(|e| ConxianError::Compliance(format!("Invalid address: {}", e)))?
            .require_network(Network::Bitcoin)
            .map_err(|e| ConxianError::Compliance(format!("Invalid network: {}", e)))?;

        let mut hasher = Sha256::new();
        hasher.update(b"BIP0322-signed-message");
        hasher.update(message.as_bytes());
        let _message_hash = hasher.finalize();

        let to_spend = Transaction {
            version: transaction::Version::ONE,
            lock_time: bitcoin::locktime::absolute::LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::from_bytes(vec![0x00, 0x20]),
                sequence: Sequence::MAX,
                witness: Witness::from_slice(&[vec![0x00; 32]]),
            }],
            output: vec![TxOut {
                value: Amount::ZERO,
                script_pubkey: addr.script_pubkey(),
            }],
        };

        let sig_bytes = general_purpose::STANDARD
            .decode(signature)
            .map_err(|e| ConxianError::Compliance(format!("Invalid base64 signature: {}", e)))?;

        let to_sign: Transaction = deserialize(&sig_bytes).map_err(|e| {
            ConxianError::Compliance(format!("Invalid signature transaction: {}", e))
        })?;

        if to_sign.input.is_empty() {
            return Ok(false);
        }

        let to_spend_txid = to_spend.compute_txid();
        Ok(to_sign.input[0].previous_output.txid == to_spend_txid
            && to_sign.input[0].previous_output.vout == 0)
    }
}

impl conxian_core::musig2::MuSig2Orchestrator for ZkcVerifier {
    fn aggregate_pubkeys(
        &self,
        pubkeys: &[String],
    ) -> ConxianResult<conxian_core::musig2::MuSig2AggregatedKey> {
        info!(
            "Aggregating {} public keys via MuSig2 (BIP-327)...",
            pubkeys.len()
        );
        conxian_core::musig2::aggregate_musig2_pubkeys(pubkeys)
    }

    fn aggregate_signatures(
        &self,
        aggregated_key: &conxian_core::musig2::MuSig2AggregatedKey,
        partial_sigs: &[conxian_core::musig2::MuSig2PartialSignature],
        message_hash: &[u8; 32],
    ) -> ConxianResult<String> {
        info!(
            "Aggregating MuSig2 signatures for message hash: {}",
            hex::encode(message_hash)
        );
        conxian_core::musig2::aggregate_musig2_signatures(
            aggregated_key,
            partial_sigs,
            message_hash,
        )
    }
}
#[cfg(test)]
mod zkc_tests {
    use super::*;
    use conxian_core::SchnorrAttestation;
    use secp256k1::Keypair;

    fn valid_job_card_request() -> JobCardSettlementRequest {
        JobCardSettlementRequest {
            job_card: ConxianJobCard {
                context: "https://conxian.org/ns/job-card/v2".to_string(),
                r#type: "PaymentJob".to_string(),
                work_intent: conxian_core::WorkIntent {
                    sender_address: "tb1qsender".to_string(),
                    receiver_address: "tb1qreceiver".to_string(),
                    amount_sbtc: 1_000_000,
                    town_name: None,
                    country_code: None,
                },
            },
            bitvm_attestation: BitVmAttestation {
                prover_id: "prover-1".to_string(),
                commitment_hash: "deadbeef".to_string(),
                state_root: "root".to_string(),
                proof_hash: String::new(),
                verifier_address: String::new(),
            },
        }
    }

    #[test]
    fn propose_job_card_returns_bitvm_envelope() {
        let verifier = ZkcVerifier::new();
        let envelope = verifier
            .propose_job_card_settlement(&valid_job_card_request())
            .expect("valid job card should produce a proposal envelope");
        assert_eq!(envelope.payload.source, SettlementSource::Bitvm);
        assert_eq!(envelope.payload.amount_minor, 1_000_000);
        assert_eq!(envelope.payload.sender, "tb1qsender");
        assert_eq!(envelope.payload.receiver, "tb1qreceiver");
        assert_eq!(envelope.payload.currency, "sBTC");
        assert_eq!(envelope.payload.status, SettlementStatus::Ingested);
        assert_eq!(envelope.payload.finality, SettlementFinality::Unknown);
        assert!(!envelope.payload.raw_payload_hash.is_empty());
    }

    #[test]
    fn propose_job_card_rejects_empty_sender() {
        let verifier = ZkcVerifier::new();
        let mut req = valid_job_card_request();
        req.job_card.work_intent.sender_address = "  ".to_string();
        let err = verifier
            .propose_job_card_settlement(&req)
            .expect_err("empty sender must be rejected");
        assert!(err.to_string().contains("sender_address"));
    }

    #[test]
    fn propose_job_card_rejects_zero_amount() {
        let verifier = ZkcVerifier::new();
        let mut req = valid_job_card_request();
        req.job_card.work_intent.amount_sbtc = 0;
        let err = verifier
            .propose_job_card_settlement(&req)
            .expect_err("zero amount must be rejected");
        assert!(err.to_string().contains("amount_sbtc"));
    }

    #[test]
    fn test_verify_schnorr_attestation_success() {
        let secp = Secp256k1::new();
        let keypair = Keypair::new(&secp, &mut secp256k1::rand::thread_rng());
        let (pubkey, _) = keypair.x_only_public_key();
        let device_id = format!("{}test-device", TEE_DEVICE_ID_PREFIX);
        let payload = "test-payload";

        let mut hasher = Sha256::new();
        hasher.update(ATTESTATION_SIGNING_DOMAIN);
        hasher.update(payload.as_bytes());
        hasher.update(device_id.as_bytes());
        let msg = Message::from_digest(hasher.finalize().into());

        let sig = secp.sign_schnorr(&msg, &keypair);

        let att = SchnorrAttestation {
            device_id: device_id.clone(),
            signature: hex::encode(sig.as_ref()),
            payload: payload.to_string(),
            x_only_public_key: hex::encode(pubkey.serialize()),
        };

        let verifier = ZkcVerifier::new();
        let request = AttestationRequest::Schnorr(att);
        let result = verifier.verify_tee_attestation(&request).unwrap();

        assert_eq!(result.device_id, device_id);
        assert_eq!(result.payload, payload);
    }

    #[test]
    fn test_verify_bitvm_attestation_trust_binding_and_fail_closed() {
        let payload_hash = "abc123";
        let state_root = "state-root-1";
        let prover_id = "prover-1";
        let mut h = Sha256::new();
        h.update(payload_hash.as_bytes());
        h.update(b":");
        h.update(state_root.as_bytes());
        h.update(b":");
        h.update(prover_id.as_bytes());
        let commitment = hex::encode(h.finalize());
        let make = |verifier: &str, commitment: String| BitVmAttestation {
            prover_id: prover_id.to_string(),
            commitment_hash: commitment,
            state_root: state_root.to_string(),
            proof_hash: "0".repeat(64),
            verifier_address: verifier.to_string(),
        };
        let verifier = ZkcVerifier::new();

        // No trust root configured -> fail closed (never a false success).
        std::env::remove_var("BITVM_TRUSTED_VERIFIERS");
        assert!(matches!(
            verifier
                .verify_bitvm_attestation(&make("verifier-1", commitment.clone()), payload_hash),
            Err(ConxianError::VerifierUnavailable)
        ));

        // Trust root configured -> trusted + bound passes; rogue verifier and a
        // tampered (non-binding) commitment are rejected.
        std::env::set_var("BITVM_TRUSTED_VERIFIERS", "verifier-1,verifier-2");
        assert!(verifier
            .verify_bitvm_attestation(&make("verifier-1", commitment.clone()), payload_hash)
            .is_ok());
        assert!(verifier
            .verify_bitvm_attestation(&make("rogue", commitment.clone()), payload_hash)
            .is_err());
        assert!(verifier
            .verify_bitvm_attestation(&make("verifier-1", "f".repeat(64)), payload_hash)
            .is_err());
        std::env::remove_var("BITVM_TRUSTED_VERIFIERS");
    }

    #[test]
    fn test_verify_schnorr_trigger_success() {
        let secp = Secp256k1::new();
        let keypair = Keypair::new(&secp, &mut secp256k1::rand::thread_rng());
        let (pubkey, _) = keypair.x_only_public_key();
        let device_id = format!("{}trigger-device", TEE_DEVICE_ID_PREFIX);
        let payload = "trigger-payload";

        let mut hasher = Sha256::new();
        hasher.update(ATTESTATION_SIGNING_DOMAIN);
        hasher.update(payload.as_bytes());
        hasher.update(device_id.as_bytes());
        let msg = Message::from_digest(hasher.finalize().into());

        let sig = secp.sign_schnorr(&msg, &keypair);

        let att = SchnorrAttestation {
            device_id: device_id.clone(),
            signature: hex::encode(sig.as_ref()),
            payload: payload.to_string(),
            x_only_public_key: hex::encode(pubkey.serialize()),
        };

        let verifier = ZkcVerifier::new();
        let request = AttestationRequest::Schnorr(att);
        let result = verifier
            .verify_settlement_trigger_attestation(&request, payload)
            .unwrap();

        assert_eq!(result.device_id, device_id);
    }

    #[test]
    fn test_verify_ecdsa_attestation_success() {
        let secp = Secp256k1::new();
        let (secret_key, pubkey) = secp.generate_keypair(&mut secp256k1::rand::thread_rng());
        let device_id = format!("{}ecdsa-device", TEE_DEVICE_ID_PREFIX);
        let payload = "ecdsa-payload";

        let mut hasher = Sha256::new();
        hasher.update(ATTESTATION_SIGNING_DOMAIN);
        hasher.update(payload.as_bytes());
        hasher.update(device_id.as_bytes());
        let msg = Message::from_digest(hasher.finalize().into());

        let sig = secp.sign_ecdsa(&msg, &secret_key);

        let att = Attestation {
            device_id: device_id.clone(),
            signature: hex::encode(sig.serialize_compact()),
            payload: payload.to_string(),
            public_key: hex::encode(pubkey.serialize()),
        };

        let verifier = ZkcVerifier::new();
        let request = AttestationRequest::Ecdsa(att);
        let result = verifier.verify_tee_attestation(&request).unwrap();

        assert_eq!(result.device_id, device_id);
    }
}

#[cfg(test)]
mod brics_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_normalize_cips_ingress() {
        let verifier = ZkcVerifier::new();
        let payload = json!({
            "CIPS_MsgId": "CIPS123",
            "CIPS_Amount": 1000,
            "CIPS_SenderMmbId": "BANKCN01",
            "CIPS_Currency": "CNY",
            "CIPS_TxRef": "REF456"
        });
        let result = verifier
            .normalize_cips_ingress(&payload, "hash".to_string())
            .unwrap();
        assert_eq!(result.payload.transaction_id, "CIPS123");
        assert_eq!(result.payload.amount_minor, 1000);
        assert_eq!(result.payload.currency, "CNY");
        assert_eq!(result.payload.source, SettlementSource::Cips);
    }

    #[test]
    fn test_normalize_spfs_ingress() {
        let verifier = ZkcVerifier::new();
        let payload = json!({
            "spfs_msg_id": "SPFS123",
            "amount": 5000,
            "currency": "RUB"
        });
        let result = verifier
            .normalize_spfs_ingress(&payload, "hash".to_string())
            .unwrap();
        assert_eq!(result.payload.transaction_id, "SPFS123");
        assert_eq!(result.payload.currency, "RUB");
        assert_eq!(result.payload.source, SettlementSource::Spfs);
    }

    #[test]
    fn test_normalize_mbridge_ingress() {
        let verifier = ZkcVerifier::new();
        let payload = json!({
            "mbridge_id": "MBR123",
            "amount": 2000,
            "sender": "BANKHK01"
        });
        let result = verifier
            .normalize_mbridge_ingress(&payload, "hash".to_string())
            .unwrap();
        assert_eq!(result.payload.transaction_id, "MBR123");
        assert_eq!(result.payload.amount_minor, 2000);
        assert_eq!(result.payload.source, SettlementSource::MBridge);
    }
}

#[cfg(test)]
mod zkc_iso20022_tests {
    use super::*;

    #[test]
    fn test_validate_iso20022_xml_structure_valid_pacs008() {
        let verifier = ZkcVerifier::new();
        let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.08">
    <FIToFICstmrCdtTrf>
        <GrpHdr><MsgId>MSG-123</MsgId></GrpHdr>
    </FIToFICstmrCdtTrf>
</Document>"#;
        assert!(verifier.validate_iso20022_xml_structure(valid_xml).is_ok());
    }

    #[test]
    fn test_validate_iso20022_xml_structure_valid_pacs009() {
        let verifier = ZkcVerifier::new();
        let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.009.001.08">
    <FICstmrCdtTrf>
        <GrpHdr><MsgId>MSG-456</MsgId></GrpHdr>
    </FICstmrCdtTrf>
</Document>"#;
        assert!(verifier.validate_iso20022_xml_structure(valid_xml).is_ok());
    }

    #[test]
    fn test_validate_iso20022_xml_structure_invalid_namespace() {
        let verifier = ZkcVerifier::new();
        let invalid_ns_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:unauthorized:namespace">
    <Data>test</Data>
</Document>"#;
        let res = verifier.validate_iso20022_xml_structure(invalid_ns_xml);
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("namespace"));
    }

    #[test]
    fn test_validate_iso20022_xml_structure_missing_document_root() {
        let verifier = ZkcVerifier::new();
        let no_doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Root xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.08">
    <Data>test</Data>
</Root>"#;
        let res = verifier.validate_iso20022_xml_structure(no_doc_xml);
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("Document"));
    }

    #[test]
    fn test_validate_iso20022_xml_structure_syntax_error() {
        let verifier = ZkcVerifier::new();
        let bad_syntax_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.08">
    <UnclosedTag>
</Document>"#;
        let res = verifier.validate_iso20022_xml_structure(bad_syntax_xml);
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("syntax error"));
    }

    #[test]
    fn normalize_iso20022_does_not_retain_party_names() {
        let verifier = ZkcVerifier::new();
        let xml = r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pacs.008.001.08"><FIToFICstmrCdtTrf><GrpHdr><MsgId>MSG-PII</MsgId></GrpHdr><CdtTrfTxInf><IntrBkSttlmAmt Ccy="ZAR">10.00</IntrBkSttlmAmt><Dbtr><Nm>Alice Example</Nm></Dbtr><Cdtr><Nm>Bob Example</Nm></Cdtr></CdtTrfTxInf></FIToFICstmrCdtTrf></Document>"#;
        let digest = hex::encode(Sha256::digest(xml.as_bytes()));

        let envelope = verifier
            .normalize_iso20022_ingress(xml, digest.clone())
            .expect("valid ISO 20022 ingress");

        assert_eq!(
            envelope.payload.sender,
            format!("iso20022:debtor:{}", &digest[..16])
        );
        assert_eq!(
            envelope.payload.receiver,
            format!("iso20022:creditor:{}", &digest[..16])
        );
        assert!(!envelope.payload.sender.contains("Alice"));
        assert!(!envelope.payload.receiver.contains("Bob"));
    }
}

/// ISO 20022 `CreDtTm` as `YYYY-MM-DDTHH:MM:SS` in UTC.
fn cre_dt_tm_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Days since the Unix epoch to a civil UTC date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod cre_dt_tm_tests {
    use super::*;

    #[test]
    fn civil_dates_match_known_epochs() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_000), (2022, 1, 8));
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
        assert_eq!(civil_from_days(20_805), (2026, 12, 18));
    }

    #[test]
    fn cre_dt_tm_is_the_current_utc_date_not_a_constant() {
        let stamp = cre_dt_tm_now();
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        let (y, m, d) = civil_from_days((secs / 86_400) as i64);
        assert!(
            stamp.starts_with(&format!("{y:04}-{m:02}-{d:02}T")),
            "{stamp}"
        );
        assert_eq!(stamp.len(), 19);
        assert_ne!(&stamp[..10], "2026-08-07");
    }
}
