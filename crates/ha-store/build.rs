use ha_compile_gate::{
    check_forbidden_mint_seal_usage, check_forbidden_proof_struct_literals,
    check_handwritten_string_match, collect_rs_files,
    contains_fn_decl, contains_manual_table_scan, strip_comments_and_cfg_test,
};
use std::fs;
use std::path::Path;

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-store`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "journal.rs::JsonlStore::append_unlocked",
    "journal.rs::JsonlStore::count_consecutive_task_crash_strikes",
    "journal.rs::JsonlStore::fold_input_scan_line",
    "journal.rs::JsonlStore::has_task_quarantine",
    "snapshot.rs::TaskSnapshotAcc::apply_entry_owned",
    "snapshot.rs::reduce_approval_resolved",
    "snapshot.rs::reduce_handoff",
    "snapshot.rs::reduce_input",
    "snapshot.rs::reduce_tool_call",
    "snapshot.rs::reduce_tool_result",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION ha-store: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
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
        if !rel.ends_with("/tests.rs")
            && rel != "tests.rs"
            && !rel.ends_with("_test.rs")
            && !rel.contains("/tests/")
        {
            violations.extend(check_forbidden_proof_struct_literals(&rel, &content));
            violations.extend(check_forbidden_mint_seal_usage(&rel, &content));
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
