//! Stage 1 DLC conformance regression (Gateway #729).
//!
//! Runs the ported fixture from `experiments/dlc-stage0` inside the Gateway
//! workspace and pins the deterministic artefact expectations. The module is
//! only compiled with `--features dlc-runtime`; the default build stays free of
//! the pinned DLC dependency stack.

#![cfg(feature = "dlc-runtime")]

use conxian_engine::bitcoin::{run_stage1_conformance, Stage1ConformanceReport};

fn report() -> Stage1ConformanceReport {
    run_stage1_conformance().expect("stage 1 conformance must pass")
}

#[test]
fn reproduces_the_stage1_fixture_expectations() {
    let report = report();
    assert_eq!(report.cet_txids.len(), 2);
    assert_eq!(report.rejection_cases, 13);
    assert_eq!(report.positive_artifacts, 10);
    assert_eq!(report.funding_txid, EXPECTED_FUNDING_TXID);
    assert_eq!(report.cet_txids, EXPECTED_CET_TXIDS);
    assert_eq!(report.refund_txid, EXPECTED_REFUND_TXID);
    assert_eq!(report.final_contract_id, EXPECTED_FINAL_CONTRACT_ID);
    assert_eq!(report.canonical_digest, EXPECTED_CANONICAL_DIGEST);
    assert_eq!(report.offer_message_sha256, EXPECTED_OFFER_MESSAGE_SHA256);
    assert_eq!(report.accept_message_sha256, EXPECTED_ACCEPT_MESSAGE_SHA256);
    assert_eq!(report.sign_message_sha256, EXPECTED_SIGN_MESSAGE_SHA256);
}

#[test]
fn is_deterministic_across_runs() {
    assert_eq!(report(), report());
}

const EXPECTED_FUNDING_TXID: &str =
    "f4f0d66c02a0491307f545692d7cbeef9aca095b43a63191bddcaebca08a3334";
const EXPECTED_CET_TXIDS: [&str; 2] = [
    "7f724daedb20461ac379dd0784eaad7acbc11099818b2162a94cbb3b756e2a97",
    "6d3042cc2050c7fc91889c1e34efd940c15f04875e56323296242178ef499ff1",
];
const EXPECTED_REFUND_TXID: &str =
    "43d205a919923fb600c96e777f65e234cfaee8a84b1d48b1d1dc695b82762199";
const EXPECTED_FINAL_CONTRACT_ID: &str =
    "e5e1c77d13b1580216e454783c6daffe8bdb184a52b72080accdbfadb19b2225";
const EXPECTED_CANONICAL_DIGEST: &str =
    "bf13afe7352577f1cd3e28ca92098cd247e5e607948ed1283b1fd9e66ead1f40";
const EXPECTED_OFFER_MESSAGE_SHA256: &str =
    "02429a798cf33c6a15bb8cd738c55ad6d581303fbd2370a2d93c79d1c36b1e4c";
const EXPECTED_ACCEPT_MESSAGE_SHA256: &str =
    "2ecb9087438980c0dc8749bce7da9b34be644038fbce20af667da92c2d00984a";
const EXPECTED_SIGN_MESSAGE_SHA256: &str =
    "2d4bfb0d31aafc3aa57693f58830dd008f8637891dbd3ba625067dfbc72d6c91";
