//! Consumer test for the Nexus `groth16-state-transition-v1` conformance vector.
//!
//! The vector is produced by Nexus (`examples/generate_bitvm_groth16_fixture.rs`)
//! and published at `vectors/groth16-state-transition-v1.json`. A byte-identical
//! copy is vendored beside this test and pinned by SHA-256, so this crate fails
//! when either side of the contract moves without the other.
//!
//! What this test does and does not establish:
//!
//! * It proves Gateway's canonical statement encoding reproduces the statement
//!   hash Nexus published. That is the join the cross-repo gate was missing.
//! * It proves the envelope schema Gateway parses is the one Nexus emits:
//!   twelve public-input slots, witness-commitment limbs in the final two.
//! * It proves every published mutation is rejected at, or before, Gateway's
//!   verifier boundary.
//! * It does **not** perform Groth16 pairings. `MockGroth16Verifier` accepts a
//!   registered `(statement_hash, proof_digest)` pair only, so "accepted" here
//!   means "the boundary and the statement/proof binding agree", nothing more.
//! * It does **not** establish the MMR append relation. Two of the mutations
//!   (`reordered_public_inputs`, `wrong_network`) are only detectable by a
//!   verifier that derives the expected public inputs from the state transition.
//!   Gateway has no such relation; it catches them through the proof binding
//!   instead. The table in `EXPECTATIONS` records that difference.

use conxian_engine::bitcoin::{
    parse_bitvm_groth16_envelope, witness_commitment_public_inputs, BitcoinBlockContext,
    BitcoinNetwork, FieldElement, Groth16Curve, Groth16Statement, Groth16VerificationRequest,
    Groth16Verifier, MockGroth16Verifier, PublicInput, VerificationError, VerificationKeyId,
    GROTH16_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::task::{Context, Poll, Waker};

/// Byte-identical copy of Nexus `vectors/groth16-state-transition-v1.json`.
const VECTOR_JSON: &str = include_str!("fixtures/groth16/nexus_state_transition_v1.json");

/// SHA-256 of the vendored file. Refresh both together.
const VECTOR_SHA256: &str = "272b271038a223f64ae2d20ccf40d810842f7686154eaf06964b078e893e63a7";

/// Nexus revision the vendored vector was copied from.
const NEXUS_SOURCE_REVISION: &str = "a1e22172f3be025b23590c8ceb0adbb5acd60605";

/// Public-input slots reserved by Nexus `nexus-state-transition-v1`.
const NEXUS_PUBLIC_INPUT_COUNT: usize = 12;

/// How Gateway is expected to reject a mutation.
#[derive(Clone, Copy)]
enum Expect {
    /// Rejected at the envelope boundary, before any backend is consulted.
    Boundary(&'static str),
    /// Accepted by the boundary, then refused because the proof no longer binds
    /// to the mutated statement.
    ProofBinding,
}

/// Mutation name -> Gateway rejection path.
///
/// `Boundary` names the exact `VerificationError` variant. `ProofBinding` means
/// the defect is invisible to Gateway's contract-only boundary and is caught by
/// the `(statement_hash, proof_digest)` binding instead, which is what a real
/// pairing backend would enforce.
const EXPECTATIONS: &[(&str, Expect)] = &[
    ("mutated_proof_byte", Expect::ProofBinding),
    (
        "trailing_proof_byte",
        Expect::Boundary("malformed_envelope"),
    ),
    ("reordered_public_inputs", Expect::ProofBinding),
    (
        "mutated_witness_commitment",
        Expect::Boundary("witness_commitment_public_input_mismatch"),
    ),
    (
        "unknown_verification_key",
        Expect::Boundary("verification_key_not_found"),
    ),
    (
        "mutated_statement_hash",
        Expect::Boundary("statement_hash_mismatch"),
    ),
    ("wrong_network", Expect::ProofBinding),
    (
        "anchor_above_current_height",
        Expect::Boundary("proof_from_future"),
    ),
];

fn vector() -> Value {
    serde_json::from_str(VECTOR_JSON).expect("vendored conformance vector is valid JSON")
}

fn decode_hex(value: &str) -> Vec<u8> {
    hex::decode(value.trim_start_matches("0x")).expect("vector hex decodes")
}

fn decode_32(value: &str) -> [u8; 32] {
    decode_hex(value)
        .try_into()
        .expect("vector value is 32 bytes")
}

/// `domain ‖ u32_be(payload.len()) ‖ payload`, the framing both repositories use.
fn domain_separated_hash(domain: &[u8], payload: &[u8]) -> [u8; 32] {
    let mut framed = Vec::with_capacity(domain.len() + 4 + payload.len());
    framed.extend_from_slice(domain);
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(payload);
    Sha256::digest(&framed).into()
}

fn current_height(vector: &Value) -> u64 {
    vector["context"]["current_block_height"]
        .as_u64()
        .expect("current block height")
}

fn positive_envelope(vector: &Value) -> Value {
    vector["positive"]["envelope"].clone()
}

/// Build Gateway's canonical statement straight from an envelope document,
/// without the integrity checks, so a mutation can be re-stated.
fn statement_from_envelope(envelope: &Value) -> Groth16Statement {
    let block = &envelope["block_context"];
    let inputs: Vec<FieldElement> = envelope["public_inputs"]
        .as_array()
        .expect("public inputs")
        .iter()
        .map(|value| {
            FieldElement::from_bytes(decode_32(value.as_str().expect("input hex")))
                .expect("canonical field element")
        })
        .collect();

    Groth16Statement {
        schema_version: envelope["schema_version"].as_u64().expect("schema") as u16,
        curve: envelope["curve"]
            .as_str()
            .expect("curve")
            .parse::<Groth16Curve>()
            .expect("supported curve"),
        circuit_id: envelope["circuit_id"]
            .as_str()
            .expect("circuit id")
            .to_owned(),
        verification_key_id: VerificationKeyId(decode_32(
            envelope["verification_key_id"].as_str().expect("key id"),
        )),
        public_inputs: PublicInput::new(inputs).expect("public inputs validate"),
        witness_commitment: decode_32(
            envelope["witness_commitment"]
                .as_str()
                .expect("witness commitment"),
        ),
        block_context: BitcoinBlockContext {
            network: block["network"]
                .as_str()
                .expect("network")
                .parse::<BitcoinNetwork>()
                .expect("supported network"),
            block_height: block["block_height"].as_u64().expect("block height"),
            block_hash: decode_32(block["block_hash"].as_str().expect("block hash")),
            max_valid_height: block["max_valid_height"].as_u64(),
        },
    }
}

/// Re-derive the statement hash after a mutation, mirroring the vector's
/// `restate` flag. A statement Gateway cannot canonicalise is left un-restated:
/// the boundary rejects it before the hash comparison anyway.
fn restate(envelope: &mut Value) {
    if let Ok(hash) = statement_from_envelope(envelope).statement_hash() {
        envelope["statement_hash"] = Value::String(hex::encode(hash));
    }
}

fn flip_hex_byte(value: &str, index: usize) -> String {
    let mut bytes = decode_hex(value);
    bytes[index] ^= 0xFF;
    hex::encode(bytes)
}

fn apply_mutation(envelope: &mut Value, mutation: &Value) {
    let target = mutation["target"].as_str().expect("mutation target");
    let operation = &mutation["operation"];
    let kind = operation["kind"].as_str().expect("mutation kind");

    let slot = match target {
        "block_context.network" => envelope["block_context"]["network"].take(),
        "block_context.block_height" => envelope["block_context"]["block_height"].take(),
        other => envelope[other].take(),
    };

    let mutated = match (kind, &slot) {
        ("flip_byte", Value::String(current)) => Value::String(flip_hex_byte(
            current,
            operation["index"].as_u64().expect("byte index") as usize,
        )),
        ("append_byte", Value::String(current)) => Value::String(format!(
            "{current}{}",
            operation["value"].as_str().expect("appended byte")
        )),
        ("swap", Value::Array(items)) => {
            let mut items = items.clone();
            let first = operation["first"].as_u64().expect("first index") as usize;
            let second = operation["second"].as_u64().expect("second index") as usize;
            items.swap(first, second);
            Value::Array(items)
        }
        ("set", _) => operation["value"].clone(),
        (other, _) => panic!("unsupported mutation kind {other}"),
    };

    match target {
        "block_context.network" => envelope["block_context"]["network"] = mutated,
        "block_context.block_height" => envelope["block_context"]["block_height"] = mutated,
        other => envelope[other] = mutated,
    }
}

fn variant(error: &VerificationError) -> &'static str {
    match error {
        VerificationError::UnsupportedSchemaVersion(_) => "unsupported_schema_version",
        VerificationError::UnsupportedCurve(_) => "unsupported_curve",
        VerificationError::InvalidCircuitId(_) => "invalid_circuit_id",
        VerificationError::InvalidFieldElement { .. } => "invalid_field_element",
        VerificationError::InvalidPublicInputs(_) => "invalid_public_inputs",
        VerificationError::InvalidWitnessCommitment(_) => "invalid_witness_commitment",
        VerificationError::WitnessCommitmentPublicInputMismatch { .. } => {
            "witness_commitment_public_input_mismatch"
        }
        VerificationError::InvalidProof(_) => "invalid_proof",
        VerificationError::InvalidVerificationKey(_) => "invalid_verification_key",
        VerificationError::VerificationKeyIdMismatch { .. } => "verification_key_id_mismatch",
        VerificationError::VerificationKeyNotFound(_) => "verification_key_not_found",
        VerificationError::VerificationKeyAssociationMismatch { .. } => {
            "verification_key_association_mismatch"
        }
        VerificationError::StatementHashMismatch { .. } => "statement_hash_mismatch",
        VerificationError::ProofExpired { .. } => "proof_expired",
        VerificationError::ProofFromFuture { .. } => "proof_from_future",
        VerificationError::CircuitMismatch { .. } => "circuit_mismatch",
        VerificationError::InvalidBlockContext(_) => "invalid_block_context",
        VerificationError::MalformedEnvelope(_) => "malformed_envelope",
        VerificationError::RawWitnessProvided => "raw_witness_provided",
        VerificationError::FixtureNotRegistered(_) => "fixture_not_registered",
        VerificationError::VerifierUnavailable => "verifier_unavailable",
        VerificationError::BackendState(_) => "backend_state",
        VerificationError::InvalidWitness(_) => "invalid_witness",
    }
}

fn registered_verifier(
    request: &Groth16VerificationRequest,
    vk_bytes: Vec<u8>,
) -> MockGroth16Verifier {
    let verifier = MockGroth16Verifier::new();
    block_on(verifier.register_fixture(request, vk_bytes)).expect("fixture registers");
    verifier
}

/// Drive a ready future to completion without pulling in an async runtime.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[test]
fn vendored_vector_matches_the_pinned_digest() {
    let digest = hex::encode(Sha256::digest(VECTOR_JSON.as_bytes()));
    assert_eq!(
        digest, VECTOR_SHA256,
        "vendored vector changed; refresh it from conxian-nexus at {NEXUS_SOURCE_REVISION} and update VECTOR_SHA256"
    );
}

#[test]
fn profile_matches_this_crate_boundary() {
    let vector = vector();
    let profile = &vector["profile"];

    assert_eq!(
        profile["schema_version"].as_u64().expect("schema version") as u16,
        GROTH16_SCHEMA_VERSION
    );
    assert_eq!(profile["curve"].as_str().expect("curve"), "bn254");
    assert_eq!(
        profile["public_input_count"]
            .as_u64()
            .expect("public input count"),
        NEXUS_PUBLIC_INPUT_COUNT as u64
    );
    assert_eq!(
        profile["circuit_id"].as_str().expect("circuit id"),
        positive_envelope(&vector)["circuit_id"]
            .as_str()
            .expect("envelope circuit id"),
        "the published profile and the envelope must name the same circuit"
    );

    let inputs = positive_envelope(&vector)["public_inputs"]
        .as_array()
        .expect("public inputs")
        .len();
    assert_eq!(inputs, NEXUS_PUBLIC_INPUT_COUNT);
}

#[test]
fn verification_key_bytes_derive_the_published_key_id() {
    let vector = vector();
    let key_bytes = decode_hex(
        vector["positive"]["verification_key"]
            .as_str()
            .expect("verification key"),
    );
    let published = VerificationKeyId(decode_32(
        vector["positive"]["verification_key_id"]
            .as_str()
            .expect("verification key id"),
    ));

    assert_eq!(
        VerificationKeyId::from_key_bytes(&key_bytes).expect("key id derives"),
        published,
        "the published key id must be the domain-separated digest of the published key bytes"
    );
}

#[test]
fn witness_commitment_limbs_occupy_the_final_two_slots() {
    let vector = vector();
    let envelope = positive_envelope(&vector);
    let commitment = decode_32(
        envelope["witness_commitment"]
            .as_str()
            .expect("witness commitment"),
    );
    let limbs = witness_commitment_public_inputs(commitment).expect("limbs encode");
    let inputs = envelope["public_inputs"].as_array().expect("public inputs");

    for (offset, limb) in limbs.iter().enumerate() {
        let slot = NEXUS_PUBLIC_INPUT_COUNT - 2 + offset;
        assert_eq!(
            hex::encode(limb.as_bytes()),
            inputs[slot].as_str().expect("public input hex"),
            "slot {slot} must carry witness-commitment limb {offset}"
        );
    }
}

#[test]
fn positive_envelope_reproduces_the_published_statement_hash() {
    let vector = vector();
    let request = parse_bitvm_groth16_envelope(positive_envelope(&vector), current_height(&vector))
        .expect("positive envelope parses");

    assert_eq!(
        hex::encode(request.statement_hash),
        vector["positive"]["envelope"]["statement_hash"]
            .as_str()
            .expect("statement hash"),
        "Gateway's canonical statement encoding must reproduce Nexus's statement hash"
    );
}

/// Nexus scopes its proof digest and receipt id to its own domains, while the
/// statement hash and verification-key id use the shared `CONXIAN-GROTH16-*`
/// contract domains. Both framing rules are `domain ‖ u32_be(len) ‖ payload`.
///
/// So `expected.proof_digest` and `expected.receipt_id` in the vector are Nexus
/// receipt values, not Gateway contract values. This test pins that boundary:
/// it recomputes the Nexus digests to prove the vector is internally consistent,
/// and asserts they are deliberately different from the contract digests so the
/// gap cannot be mistaken for agreement later.
#[test]
fn nexus_receipt_values_are_nexus_scoped() {
    const NEXUS_PROOF_DIGEST_DOMAIN: &[u8] = b"CONXIAN-NEXUS-CANONICAL-BITVM-PROOF-DIGEST-V1";
    const NEXUS_RECEIPT_ID_DOMAIN: &[u8] = b"CONXIAN-NEXUS-CANONICAL-BITVM-RECEIPT-ID-V1";

    let vector = vector();
    let request = parse_bitvm_groth16_envelope(positive_envelope(&vector), current_height(&vector))
        .expect("positive envelope parses");
    let expected = &vector["positive"]["expected"];

    let nexus_proof_digest =
        domain_separated_hash(NEXUS_PROOF_DIGEST_DOMAIN, request.proof.as_bytes());
    assert_eq!(
        hex::encode(nexus_proof_digest),
        expected["proof_digest"].as_str().expect("proof digest"),
        "the vector's proof digest must be the Nexus-domain digest"
    );

    let mut receipt_payload = [0u8; 64];
    receipt_payload[..32].copy_from_slice(&request.statement_hash);
    receipt_payload[32..].copy_from_slice(&nexus_proof_digest);
    assert_eq!(
        hex::encode(domain_separated_hash(
            NEXUS_RECEIPT_ID_DOMAIN,
            &receipt_payload
        )),
        expected["receipt_id"].as_str().expect("receipt id"),
        "the vector's receipt id must be the Nexus-domain receipt"
    );

    assert_ne!(
        request.proof.digest(),
        nexus_proof_digest,
        "Gateway's contract proof digest and Nexus's receipt proof digest must stay distinguishable"
    );
}

#[test]
fn positive_envelope_is_accepted_by_the_boundary_verifier() {
    let vector = vector();
    let request = parse_bitvm_groth16_envelope(positive_envelope(&vector), current_height(&vector))
        .expect("positive envelope parses");
    let key_bytes = decode_hex(
        vector["positive"]["verification_key"]
            .as_str()
            .expect("verification key"),
    );
    let verifier = registered_verifier(&request, key_bytes);

    let result =
        block_on(verifier.verify(&request)).expect("positive vector is accepted at the boundary");
    assert!(result.valid);
}

#[test]
fn every_negative_mutation_is_rejected_where_expected() {
    let vector = vector();
    let positive =
        parse_bitvm_groth16_envelope(positive_envelope(&vector), current_height(&vector))
            .expect("positive envelope parses");
    let key_bytes = decode_hex(
        vector["positive"]["verification_key"]
            .as_str()
            .expect("verification key"),
    );
    let verifier = registered_verifier(&positive, key_bytes);
    let height = current_height(&vector);

    let negatives = vector["negative"].as_array().expect("negative vectors");
    assert_eq!(
        negatives.len(),
        EXPECTATIONS.len(),
        "every published mutation needs a Gateway expectation"
    );

    for mutation in negatives {
        let name = mutation["name"].as_str().expect("mutation name");
        let expectation = EXPECTATIONS
            .iter()
            .find(|(expected, _)| *expected == name)
            .map(|(_, expectation)| *expectation)
            .unwrap_or_else(|| panic!("mutation {name} has no Gateway expectation"));

        let mut envelope_doc = positive_envelope(&vector);
        apply_mutation(&mut envelope_doc, mutation);
        if mutation["restate"].as_bool().unwrap_or(false) {
            restate(&mut envelope_doc);
        }

        let error = match parse_bitvm_groth16_envelope(envelope_doc, height) {
            Err(error) => match expectation {
                Expect::Boundary(expected) => {
                    assert_eq!(variant(&error), expected, "mutation {name} rejected as {error}");
                    continue;
                }
                Expect::ProofBinding => panic!(
                    "mutation {name} must reach the verifier, but the boundary rejected it as {error}"
                ),
            },
            Ok(request) => match block_on(verifier.verify(&request)) {
                Ok(_) => panic!("mutation {name} was accepted"),
                Err(error) => error,
            },
        };

        match expectation {
            Expect::ProofBinding => assert!(
                matches!(
                    error,
                    VerificationError::FixtureNotRegistered(_) | VerificationError::InvalidProof(_)
                ),
                "mutation {name} must be caught by the statement/proof binding, got {error}"
            ),
            Expect::Boundary(expected) => {
                assert_eq!(
                    variant(&error),
                    expected,
                    "mutation {name} rejected as {error}"
                )
            }
        }
    }
}

#[test]
fn raw_witness_material_is_refused() {
    let vector = vector();
    let mut envelope = positive_envelope(&vector);
    envelope["witness"] =
        json!(["0000000000000000000000000000000000000000000000000000000000000001"]);

    let error = parse_bitvm_groth16_envelope(envelope, current_height(&vector))
        .expect_err("raw witness material must not enter the boundary");
    assert_eq!(variant(&error), "raw_witness_provided");
}
