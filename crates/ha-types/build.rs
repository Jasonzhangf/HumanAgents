use ha_compile_gate::{
    check_forbidden_mint_seal_usage, check_forbidden_proof_struct_literals,
    check_handwritten_string_match, check_ontology_egress_unwrap_leakage,
    check_ontology_proof_struct_fields, check_ontology_serde_entry_bypass, collect_rs_files,
    contains_fn_decl, contains_manual_table_scan, strip_comments_and_cfg_test,
};
use std::fs;
use std::path::Path;

// Zero-tolerance compile-time AST gates for `ha-types`.
const ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS: &[&str] = &[];
const ALLOWED_G13_PUB_PROOF_STRUCTS: &[&str] = &[];
const ALLOWED_G14_DEREF_TYPES: &[&str] = &[];
const ALLOWED_G14_STR_REF_MACRO_TYPES: &[&str] = &[];
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[];

fn is_non_test_source(rel: &str) -> bool {
    !rel.ends_with("/tests.rs")
        && rel != "tests.rs"
        && !rel.ends_with("_test.rs")
        && !rel.contains("/tests/")
}

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION ha-types: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
    if !src_dir.exists() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(content) = fs::read_to_string(&file) else { continue };
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();
        for (idx, line) in lines.iter().copied().enumerate() {
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel,
                    idx + 1
                ));
            }
        }
        if is_non_test_source(&rel) {
            // G12/G13a/G14: AST ontology boundary mediation checks across 100% of ha-types/src/.
            violations.extend(check_ontology_serde_entry_bypass(
                &rel,
                &content,
                ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS,
            ));
            violations.extend(check_ontology_proof_struct_fields(
                &rel,
                &content,
                ALLOWED_G13_PUB_PROOF_STRUCTS,
            ));
            violations.extend(check_ontology_egress_unwrap_leakage(
                &rel,
                &content,
                ALLOWED_G14_DEREF_TYPES,
                ALLOWED_G14_STR_REF_MACRO_TYPES,
            ));
            // G13b/G13c: files outside `src/ontology/` must never construct proof literals or touch SubjectMintSeal.
            if !rel.starts_with("ontology/") {
                violations.extend(check_forbidden_proof_struct_literals(&rel, &content));
                violations.extend(check_forbidden_mint_seal_usage(&rel, &content));
            }
            // G15: AST check forbidding handwritten string-literal `match`, `matches!`, and `if` chains.
            violations.extend(check_handwritten_string_match(
                &rel,
                &content,
                ALLOWED_G15_LEGACY_STRING_MATCH_FNS,
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
