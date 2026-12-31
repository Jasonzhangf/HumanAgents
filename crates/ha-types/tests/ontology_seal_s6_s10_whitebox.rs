use std::fs;
use std::path::Path;

const SEALED_S6_S10_STRUCTS: &[&str] = &[
    "AdmittedEscalationTriage",
    "AdmittedInboxIntake",
    "ValidatedChatIntake",
    "AdmittedChatIntakeRoute",
    "AdmittedPatrolEvent",
    "AdmittedMemorySettlement",
    "AdmittedDesignTransition",
    "AdmittedQqbotInbound",
    "AdmittedClusterRoute",
    "ValidatedProviderSelect",
    "AdmittedProviderSelect",
    "ValidatedProviderFailover",
    "AdmittedProviderFailover",
];

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn subject_mint_seal_exists_and_is_zero_cost() {
    let seal_path = repo_root().join("crates/ha-types/src/ontology/seal.rs");
    let src = fs::read_to_string(&seal_path)
        .unwrap_or_else(|_| panic!("missing {}", seal_path.display()));
    assert!(src.contains("pub struct SubjectMintSeal(())"));
    assert!(src.contains("pub const fn __mint_seal() -> SubjectMintSeal"));

    let mod_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/mod.rs")).unwrap();
    assert!(mod_src.contains("pub mod seal;"));
    assert!(mod_src.contains("pub use seal::*;"));
}

#[test]
fn g13a_allowlist_burns_all_13_s6_s10_proof_structs() {
    let build_src = fs::read_to_string(repo_root().join("crates/ha-types/build.rs")).unwrap();
    let start = build_src
        .find("const ALLOWED_G13_PUB_PROOF_STRUCTS")
        .expect("ALLOWED_G13_PUB_PROOF_STRUCTS missing");
    let block = &build_src[start..];
    let end = block.find("];").expect("allowlist closing bracket");
    let allowlist = &block[..end];

    for name in SEALED_S6_S10_STRUCTS {
        assert!(
            !allowlist.contains(&format!("\"{name}\"")),
            "ALLOWED_G13_PUB_PROOF_STRUCTS must remove sealed struct `{name}`"
        );
    }
    let remaining = allowlist
        .lines()
        .filter(|l| l.trim_start().starts_with('"'))
        .count();
    assert!(
        remaining <= 23,
        "expected G13a ratchet burned from 36 -> <= 23 (one-way monotonic burn), got {remaining}"
    );
}

#[test]
fn ast_gate_defines_g13c_and_hardens_g13b_single_segment() {
    let ast_src =
        fs::read_to_string(repo_root().join("crates/ha-compile-gate/src/ast_gate.rs")).unwrap();
    assert!(
        ast_src.contains("pub fn check_forbidden_mint_seal_usage("),
        "ast_gate.rs must export check_forbidden_mint_seal_usage"
    );
    assert!(
        ast_src.contains("[G13c]"),
        "ast_gate.rs must emit [G13c] violation code"
    );
    assert!(
        ast_src.contains("segments.len() == 1"),
        "G13b local_structs exemption must require single-segment paths"
    );
}
