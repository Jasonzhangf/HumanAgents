use std::fs;
use std::path::{Path, PathBuf};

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
    let mut registry_source = String::new();
    let mut compiled_chip_defs: Vec<(String, usize, String)> = Vec::new();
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
        if rel == "subjects/mod.rs" {
            registry_source = content.clone();
        }
        let prod = strip_comments_and_cfg_test(&content);
        let in_subjects = rel.starts_with("subjects/");
        let in_pure_chip_domain = PURE_CHIP_DOMAINS.iter().any(|p| rel.starts_with(p));
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().copied().enumerate() {
            let line_no = idx + 1;

            if line.trim_start().starts_with("#[") && line.contains("compile_chips") {
                if let Some(chip_fn) = find_following_fn_name(&lines, idx + 1) {
                    compiled_chip_defs.push((rel.clone(), line_no, chip_fn));
                }
            }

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

    // G9: every #[compile_chips] function must be registered in REGISTERED_CHIPS_TABLE (subjects/mod.rs)
    for (rel, line_no, chip_fn) in compiled_chip_defs {
        let needle = format!("\"{}\"", chip_fn);
        if !registry_source.contains(&needle) {
            violations.push(format!(
                "COMPILE_GATE_VIOLATION [G9]: src/{}:{}: `#[compile_chips]` fn `{}` is not registered in `REGISTERED_CHIPS_TABLE` (subjects/mod.rs).",
                rel, line_no, chip_fn
            ));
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

fn contains_let_discard(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("let _ =") || trimmed.starts_with("let _=") || line.contains("let _ =")
}

fn contains_manual_table_scan(lines: &[&str], start_idx: usize) -> bool {
    if !lines.get(start_idx).map(|l| l.contains("_TABLE")).unwrap_or(false) {
        return false;
    }
    let window = collect_statement_window(lines, start_idx, 4);
    let compact: String = window.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("_TABLE.iter().find(")
        || compact.contains("_TABLE.iter().find_map(")
        || compact.contains("_TABLE.iter().any(")
}

fn collect_statement_window(lines: &[&str], start_idx: usize, max_lines: usize) -> String {
    let mut buf = String::new();
    let end = (start_idx + max_lines).min(lines.len());
    for line in &lines[start_idx..end] {
        buf.push_str(line);
        buf.push(' ');
        if line.contains(';') {
            break;
        }
    }
    buf
}

fn find_following_fn_name(lines: &[&str], start_idx: usize) -> Option<String> {
    let end = (start_idx + 6).min(lines.len());
    for line in &lines[start_idx..end] {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("pub fn ")
            .or_else(|| trimmed.strip_prefix("pub(crate) fn "))
            .or_else(|| trimmed.strip_prefix("fn "))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn contains_fn_decl(line: &str, fn_name: &str) -> bool {
    let needle = format!("fn {}", fn_name);
    if let Some(pos) = line.find(&needle) {
        let after = &line[pos + needle.len()..];
        let next = after.chars().next();
        matches!(next, Some('(' | '<' | ' ' | '\t'))
    } else {
        false
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Strips `//` line comments and `/* ... */` block comments (preserving newlines and string literals),
/// then truncates at the first `#[cfg(test)]` attribute line so only production code is scanned.
fn strip_comments_and_cfg_test(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut block_depth = 0usize;
    let mut in_line_comment = false;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
                continue;
            }
            if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                continue;
            }
            if b == b'\n' {
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        if in_string {
            out.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }

        // Preserve UTF-8 multi-byte characters safely
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    let mut prod = String::with_capacity(out.len());
    for line in out.lines() {
        if line.trim_start().starts_with("#[cfg(test)]") {
            break;
        }
        prod.push_str(line);
        prod.push('\n');
    }
    prod
}
