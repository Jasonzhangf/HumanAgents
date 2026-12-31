use std::path::Path;

fn read_file(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|err| panic!("read {rel}: {err}"))
}

#[test]
fn sealed_mint_and_into_parts_use_shared_macros() {
    let seal = read_file("src/ontology/seal.rs");
    for needle in [
        "macro_rules! sealed_mint_fn",
        "macro_rules! sealed_into_parts_fn",
    ] {
        assert!(seal.contains(needle), "seal.rs missing {needle}");
    }

    for (rel, needles) in [
        (
            "src/ontology/s10_provider_routing.rs",
            &[
                "sealed_mint_fn!(ValidatedProviderSelectInput",
                "sealed_mint_fn!(AdmittedProviderSelectInput",
            ][..],
        ),
        (
            "src/ontology/s6_escalation_intake.rs",
            &[
                "sealed_mint_fn!(AdmittedEscalationTriageInput",
                "sealed_mint_fn!(ValidatedChatIntakeInput",
                "sealed_into_parts_fn!(InboxIntakeParts",
                "sealed_into_parts_fn!(ChatIntakeParts",
            ][..],
        ),
        (
            "src/ontology/s7_patrol_telemetry.rs",
            &["sealed_into_parts_fn!(PatrolEventParts"][..],
        ),
        (
            "src/ontology/s8_knowledge_design.rs",
            &["sealed_mint_fn!(AdmittedMemorySettlementInput"][..],
        ),
    ] {
        let source = read_file(rel);
        for needle in needles {
            assert!(
                source.contains(needle),
                "{rel} must construct sealed fields via shared macro: {needle}"
            );
        }
    }
}

#[test]
fn g13c_visitor_uses_shared_reference_and_import_helpers() {
    let ast_gate = read_file("../ha-compile-gate/src/ast_gate.rs");
    for needle in [
        "fn run_visitor_gate<V: ViolationVisitor>",
        "fn check_path_segments",
        "fn check_import_ident",
    ] {
        assert!(
            ast_gate.contains(needle),
            "ast_gate.rs must share G13c visitor logic via {needle}"
        );
    }
}
