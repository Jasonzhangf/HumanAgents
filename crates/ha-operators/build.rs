use std::fs;
use std::path::Path;
use ha_compile_gate::*;

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-operators]: {} violation(s) detected:\n{}",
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
        let content = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(err) => {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [IO]: failed to read src/{}: {}",
                    rel, err
                ));
                continue;
            }
        };
        let prod = strip_comments_and_cfg_test(&content);
        let in_subjects = rel.starts_with("subjects/");
        let in_pure_chip_domain = PURE_CHIP_DOMAINS.iter().any(|p| rel.starts_with(p));
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().copied().enumerate() {
            let line_no = idx + 1;

            // G1: forbid bypassing table engine via manual table iteration or local table_rows/table_select helpers
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine::find_rule / compile_chips.",
                    rel, line_no
                ));
            }

            // G3: forbid empty cold-slot CompositeChip<()> in src/subjects/
            if in_subjects && line.contains("CompositeChip<()>") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G3]: src/{}:{}: CompositeChip<()> empty cold-slot is forbidden in subjects/; bind real subject input/output types.",
                    rel, line_no
                ));
            }

            // G7: pure chip domains (subjects/, fsm/) must stay zero-IO; effectors live outside.
            if in_pure_chip_domain {
                for needle in FORBIDDEN_PURE_DOMAIN_IO {
                    if line.contains(needle) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G7]: src/{}:{}: `{}` is forbidden in pure chip domain {}; collect the IO fact in the runtime/effector caller and pass it in.",
                            rel, line_no, needle, PURE_CHIP_DOMAINS.iter().find(|p| rel.starts_with(*p)).unwrap_or(&"")
                        ));
                    }
                }
            }

            // G8: forbid a second FSM declaration path in production src.
            // Ontology `Transitions` (bound once via ha_ontology) is the single FSM evaluator;
            // `TableFsmSpec` / `appsdk_table_engine::transition` / `::execute` would dual-track it.
            // See docs/architecture/fsm-evaluation-authority.md.
            for needle in FORBIDDEN_SECOND_FSM_PATHS {
                if line.contains(needle) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G8]: src/{}:{}: `{}` introduces a second FSM declaration path; production FSM evaluation must go through the single ontology `Transitions` binding (docs/architecture/fsm-evaluation-authority.md).",
                        rel, line_no, needle
                    ));
                }
            }

            // G6: forbid silent `let _ =` on authoritative JSONL write paths
            if contains_let_discard(line) {
                let stmt = collect_statement_window(&lines, idx, 5);
                for call in FORBIDDEN_SILENT_WRITE_CALLS {
                    if stmt.contains(call) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G6]: src/{}:{}: silent `let _ =` on authoritative write `{}` is forbidden; propagate or handle the error explicitly.",
                            rel, line_no, call
                        ));
                    }
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Pure chip domain directories: zero std::fs / std::process / subprocess IO allowed.
/// Effector modules (tool_ops/, wasm_chips/, code_intel/, *_op.rs with explicit IO)
/// stay outside these directories and own all host IO.
const PURE_CHIP_DOMAINS: &[&str] = &["subjects/", "fsm/"];

const FORBIDDEN_PURE_DOMAIN_IO: &[&str] = &[
    "std::fs::",
    "std::process::",
    "tokio::fs::",
    "Command::new(",
];

/// Second FSM declaration paths forbidden in production code (see
/// `docs/architecture/fsm-evaluation-authority.md`). The engine APIs stay available to
/// `tests/table_binding.rs`, which is stripped from this gate by `strip_comments_and_cfg_test`
/// only for `#[cfg(test)]`; integration tests live outside `src/` and are not scanned.
const FORBIDDEN_SECOND_FSM_PATHS: &[&str] = &[
    "TableFsmSpec",
    "TableFsmDriver",
    "appsdk_table_engine::transition",
    "appsdk_table_engine::execute",
];

const FORBIDDEN_SILENT_WRITE_CALLS: &[&str] = &[
    "append_jsonl_line(",
    "append_jsonl_line_with_mode(",
];

