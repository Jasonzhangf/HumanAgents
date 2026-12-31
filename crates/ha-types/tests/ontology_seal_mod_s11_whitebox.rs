use ha_types::AuthoritativeStatusProjection;
use std::fs;
use std::path::Path;

const SEALED_MOD_S11_G13A_STRUCTS: &[&str] = &[
    "ValidatedPolicyScope",
    "AuthorizedPolicyScope",
    "AuthorizedPolicyPlan",
    "ValidatedWorkspaceRole",
    "AdmittedWorkspaceCreate",
    "AdmittedBugCreate",
    "AdmittedBugTransition",
    "AdmittedBugDispatch",
    "AdmittedTicketDispatch",
    "AdmittedTicketSettlement",
    "ValidatedCloseTurnOwnership",
    "AdmittedCloseTurn",
    "AuthoritativeStatusProjection",
    "ValidatedBoardProjectionScope",
    "AdmittedBoardProjection",
    "ValidatedBugViewInputs",
    "AdmittedBugViewProjection",
];

const REMAINING_S4_S5_G13A_STRUCTS: &[&str] = &[
    "AdmittedReviewAcceptance",
    "AdmittedStreamStepRoute",
    "AdmittedTaskCreate",
    "AdmittedTaskMutation",
    "AdmittedTaskWakeup",
    "AdmittedToolBatch",
];

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

fn struct_body<'a>(src: &'a str, name: &str) -> &'a str {
    let marker = format!("pub struct {name} {{");
    let start = src
        .find(&marker)
        .unwrap_or_else(|| panic!("missing `{marker}`"));
    let body_start = start + marker.len();
    let end = src[body_start..]
        .find('}')
        .unwrap_or_else(|| panic!("missing closing brace for `{name}`"));
    &src[body_start..body_start + end]
}

#[test]
fn g13a_allowlist_burns_all_17_mod_s11_proof_structs() {
    let build_src = fs::read_to_string(repo_root().join("crates/ha-types/build.rs")).unwrap();
    let start = build_src
        .find("const ALLOWED_G13_PUB_PROOF_STRUCTS")
        .expect("ALLOWED_G13_PUB_PROOF_STRUCTS missing");
    let block = &build_src[start..];
    let end = block.find("];").expect("allowlist closing bracket");
    let allowlist = &block[..end];

    for name in SEALED_MOD_S11_G13A_STRUCTS {
        assert!(
            !allowlist.contains(&format!("\"{name}\"")),
            "ALLOWED_G13_PUB_PROOF_STRUCTS must remove sealed struct `{name}`"
        );
    }
    let remaining: Vec<&str> = allowlist
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            t.strip_prefix('"').and_then(|s| s.split('"').next())
        })
        .collect();
    assert!(
        remaining.len() <= REMAINING_S4_S5_G13A_STRUCTS.len()
            && remaining
                .iter()
                .all(|s| REMAINING_S4_S5_G13A_STRUCTS.contains(s)),
        "expected G13a ratchet burned from 23 -> <= 6 (subset of s4/s5 remaining), got: {remaining:?}"
    );
}

#[test]
fn mod_and_s11_proof_structs_have_private_fields_and_mint_constructors() {
    let mod_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/mod.rs")).unwrap();
    let s11_src =
        fs::read_to_string(repo_root().join("crates/ha-types/src/ontology/s11_projection.rs"))
            .unwrap();

    for (label, src, name) in [
        ("ontology/mod.rs", mod_src.as_str(), "ValidatedPolicyScope"),
        ("ontology/mod.rs", mod_src.as_str(), "AuthorizedPolicyScope"),
        ("ontology/mod.rs", mod_src.as_str(), "AuthorizedPolicyPlan"),
        ("ontology/mod.rs", mod_src.as_str(), "ValidatedWorkspaceRole"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedWorkspaceCreate"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedBugCreate"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedBugTransition"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedBugDispatch"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedTicketDispatch"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedTicketSettlement"),
        ("ontology/mod.rs", mod_src.as_str(), "ValidatedCloseTurnOwnership"),
        ("ontology/mod.rs", mod_src.as_str(), "AdjudicatedCloseTurnConservation"),
        ("ontology/mod.rs", mod_src.as_str(), "AdmittedCloseTurn"),
        ("ontology/s11_projection.rs", s11_src.as_str(), "AuthoritativeStatusProjection"),
        ("ontology/s11_projection.rs", s11_src.as_str(), "ValidatedBoardProjectionScope"),
        ("ontology/s11_projection.rs", s11_src.as_str(), "AdmittedBoardProjection"),
        ("ontology/s11_projection.rs", s11_src.as_str(), "ValidatedBugViewInputs"),
        ("ontology/s11_projection.rs", s11_src.as_str(), "AdmittedBugViewProjection"),
    ] {
        let body = struct_body(src, name);
        let pub_lines: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("pub "))
            .collect();
        assert!(
            pub_lines.is_empty(),
            "{label}: `{name}` must have zero pub fields, found: {pub_lines:?}"
        );
        let impl_marker = format!("impl {name} {{");
        let start = src
            .find(&impl_marker)
            .unwrap_or_else(|| panic!("{label}: missing `{impl_marker}`"));
        let impl_section = &src[start..];
        let has_manual_mint = impl_section.contains("pub fn mint(")
            && impl_section.contains("SubjectMintSeal");
        let has_macro_mint = impl_section.contains("sealed_mint_fn!(");
        assert!(
            has_manual_mint || has_macro_mint,
            "{label}: `{name}` must expose sealed `mint` directly or via `sealed_mint_fn!`"
        );
    }

    // Unsealed constructors must be gone from ontology/mod.rs.
    for removed in [
        "impl AdmittedBugCreate {\n    pub fn new(",
        "impl AdmittedBugTransition {\n    pub fn new(",
        "impl AdmittedBugDispatch {\n    pub fn new(",
        "impl AdmittedTicketDispatch {\n    pub fn new(",
        "impl AdmittedTicketSettlement {\n    pub fn new(",
    ] {
        assert!(
            !mod_src.contains(removed),
            "unsealed constructor must be replaced with mint(): {removed}"
        );
    }

    // AuthoritativeStatusProjection keeps Default + serde Serialize/Deserialize.
    let empty = AuthoritativeStatusProjection::default();
    let json = serde_json::to_value(&empty).expect("serialize AuthoritativeStatusProjection");
    let back: AuthoritativeStatusProjection =
        serde_json::from_value(json).expect("deserialize AuthoritativeStatusProjection");
    assert_eq!(back, empty);
}
