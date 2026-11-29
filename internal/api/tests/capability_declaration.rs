//! Cross-repo conformance (Core #440, Gateway #526): the Gateway publishes a
//! capability declaration and must fail closed when the pinned Core taxonomy moves.
//!
//! The declaration states known identifiers only. It is not an adapter
//! registration, a runtime observation or a production-support claim.

use lib_conxian_core::capability::{
    capability_contract, consumer_declaration_template, known_chains,
    ConsumerCapabilityDeclaration, ConsumerDeclarationError, MaturityState, CHAIN_TAXONOMY_VERSION,
};
use lib_conxian_core::control_model::{Chain, ChainFamily};

const REPOSITORY: &str = "Conxian/conxian-gateway";

fn declaration_source() -> String {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/capability/consumer_declaration.json"
    ))
    .expect("capability declaration fixture must exist")
}

fn declaration() -> ConsumerCapabilityDeclaration {
    serde_json::from_str(&declaration_source()).expect("declaration must deserialize")
}

#[test]
fn declaration_tracks_the_pinned_core_taxonomy() {
    let source = declaration_source();
    let declaration = declaration();
    assert_eq!(declaration.consumer, REPOSITORY);
    declaration
        .validate_complete()
        .expect("Gateway declaration must satisfy the Core contract");
    assert_eq!(declaration.chains.len(), known_chains().len());

    let mut expected = serde_json::to_string_pretty(&consumer_declaration_template(REPOSITORY))
        .expect("template is serializable");
    expected.push('\n');
    assert_eq!(
        source, expected,
        "declaration is stale against the pinned Core taxonomy; regenerate it from \
         `consumer_declaration_template`"
    );
}

#[test]
fn pinned_contract_artifact_is_current() {
    let contract = capability_contract().expect("Core's embedded contract must validate");
    assert_eq!(contract.taxonomy_version, CHAIN_TAXONOMY_VERSION);
    assert_eq!(contract.chains.len(), known_chains().len());
    assert_eq!(contract.trust_root, Chain::Bitcoin);
    assert!(contract.universal_chain);
    assert!(!contract.native_conxian_token);
}

#[test]
fn overstated_stale_and_lossy_declarations_are_rejected() {
    let mut overstated = declaration();
    overstated.chains[0].maturity = MaturityState::ProductionSupported;
    assert!(matches!(
        overstated.validate_complete(),
        Err(ConsumerDeclarationError::OverstatedMaturity { .. })
    ));

    let mut stale = declaration();
    stale.taxonomy_version = "0.9.0".into();
    assert_eq!(
        stale.validate_complete(),
        Err(ConsumerDeclarationError::StaleTaxonomyVersion)
    );

    let mut lossy = declaration();
    lossy.chains[0].family = ChainFamily::Evm;
    assert!(matches!(
        lossy.validate_complete(),
        Err(ConsumerDeclarationError::LossyFamily { .. })
    ));
}
