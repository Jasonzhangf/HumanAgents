use std::fs;
use std::path::Path;

const SEALED_S4_S5_STRUCTS: &[&str] = &[
    "AdmittedTaskCreate",
    "AdmittedTaskWakeup",
    "AdmittedTaskMutation",
    "AdmittedToolBatch",
    "AdmittedStreamStepRoute",
    "AdmittedReviewAcceptance",
];

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn g13a_allowlist_burns_all_6_s4_s5_proof_structs() {
    let build_src = fs::read_to_string(repo_root().join("crates/ha-types/build.rs")).unwrap();
    let start = build_src
        .find("const ALLOWED_G13_PUB_PROOF_STRUCTS")
        .expect("ALLOWED_G13_PUB_PROOF_STRUCTS missing");
    let block = &build_src[start..];
    let end = block.find("];").expect("allowlist closing bracket");
    let allowlist = &block[..end];

    for name in SEALED_S4_S5_STRUCTS {
        assert!(
            !allowlist.contains(&format!("\"{name}\"")),
            "ALLOWED_G13_PUB_PROOF_STRUCTS must remove sealed struct `{name}`"
        );
    }
}

#[test]
fn s4_and_s5_proof_structs_use_mint_seal_and_into_parts() {
    let s4_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/s4_execution.rs"))
            .unwrap();
    let s5_src = fs::read_to_string(
        repo_root().join("crates/ha-types/src/ontology/s5_turn_verification.rs"),
    )
    .unwrap();

    for (file_label, src, structs) in [
        (
            "s4_execution.rs",
            s4_src.as_str(),
            &[
                "AdmittedTaskCreate",
                "AdmittedTaskWakeup",
                "AdmittedTaskMutation",
            ][..],
        ),
        (
            "s5_turn_verification.rs",
            s5_src.as_str(),
            &[
                "AdmittedToolBatch",
                "AdmittedStreamStepRoute",
                "AdmittedReviewAcceptance",
            ][..],
        ),
    ] {
        let seal_src =
            fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/seal.rs")).unwrap();
        let macro_mint_sealed = seal_src.contains("pub fn mint(_seal: $crate::ontology::SubjectMintSeal");
        assert!(
            src.contains("SubjectMintSeal") || (src.contains("sealed_mint_fn!(") && macro_mint_sealed),
            "{file_label} must enforce SubjectMintSeal directly or via sealed_mint_fn!"
        );
        for name in structs {
            let impl_marker = format!("impl {name}");
            let start = src
                .find(&impl_marker)
                .unwrap_or_else(|| panic!("{file_label} missing `{impl_marker}`"));
            let section = &src[start..];
            assert!(
                section.contains("pub fn mint(_seal: SubjectMintSeal")
                    || (section.contains("sealed_mint_fn!(") && macro_mint_sealed),
                "{file_label} `{name}` must expose `pub fn mint(_seal: SubjectMintSeal, ...)` directly or via `sealed_mint_fn!`"
            );
            assert!(
                section.contains("pub fn into_parts(self)")
                    || section.contains("sealed_into_parts_fn!("),
                "{file_label} `{name}` must expose `pub fn into_parts(self)` directly or via `sealed_into_parts_fn!`"
            );
        }
    }
}
