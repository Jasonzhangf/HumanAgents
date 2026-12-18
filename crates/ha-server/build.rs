use std::fs;
use std::path::{Path, PathBuf};

// Explicitly registered ha-server tables. Every const/static/LazyLock/OnceLock `*_TABLE`
// declaration in this crate must be listed here with its owner reason.
const ALLOWED_SERVER_TABLES: &[&str] = &[
    // CLI argument/subcommand dispatch in main.rs (non-business CLI routing).
    "CLI_CONFIG_FLAG_TABLE",
    "SERVER_CLI_COMMAND_TABLE",
    "DAEMON_CLI_SUBCOMMAND_TABLE",
    // CLI client route dispatch tables (HTTP client mapping only).
    "CLI_BUG_OP_ROUTE_TABLE",
    "CLI_CLIENT_COMMAND_TABLE",
    // HTTP protocol route table (transport mount table; permissions live in ha-config).
    "HTTP_PROTOCOL_ROUTE_TABLE",
    // ACP JSON-RPC method route table (transport dispatch; permissions live in ha-config).
    "ACP_METHOD_TABLE",
];

const FORBIDDEN_SILENT_CALLS: &[&str] = &[
    "stop_agent_cascade(",
    "qqbot_start_gateway(",
    "cas_task_transition(",
    "reopen_bug(",
    "record_task_input(",
    "enqueue_task_turn(",
    "store.append(",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION [ha-server]: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();

    // G5 (Cargo.toml): forbid ha-store / ha_store in [dependencies]
    let cargo_toml = crate_dir.join("Cargo.toml");
    if cargo_toml.exists() {
        match fs::read_to_string(&cargo_toml) {
            Ok(content) => check_cargo_toml(&content, &mut violations),
            Err(err) => violations.push(format!(
                "COMPILE_GATE_VIOLATION [IO]: failed to read Cargo.toml: {}",
                err
            )),
        }
    }

    let src_dir = crate_dir.join("src");
    if !src_dir.exists() {
        return if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        };
    }

    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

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
        let lines: Vec<&str> = prod.lines().collect();

        for (idx, line) in lines.iter().copied().enumerate() {
            let line_no = idx + 1;

            // G1: forbid bypassing table engine (statement-window, whitespace-normalized)
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel, line_no
                ));
            }

            // G2: forbid unregistered decision tables in ha-server (const/static/LazyLock/OnceLock)
            if let Some(table_name) = extract_table_decl_name(line) {
                if !ALLOWED_SERVER_TABLES.contains(&table_name) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: decision table `{}` is forbidden in ha-server; register it explicitly with owner reason or sink it into ha-operators.",
                        rel, line_no, table_name
                    ));
                }
            }

            // G6: forbid silent `let _ =` on authoritative write paths
            if contains_let_discard(line) {
                let stmt = collect_statement_window(&lines, idx, 5);
                for call in FORBIDDEN_SILENT_CALLS {
                    if stmt.contains(call) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G6]: src/{}:{}: silent `let _ =` on authoritative write `{}` is forbidden; propagate or handle the error explicitly.",
                            rel, line_no, call
                        ));
                    }
                }
            }

            // G4: forbid direct access to bugs.jsonl / tickets.jsonl
            if line.contains("\"bugs.jsonl\"") || line.contains("\"tickets.jsonl\"") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G4]: src/{}:{}: direct reference to bugs.jsonl/tickets.jsonl is forbidden in ha-server.",
                    rel, line_no
                ));
            }

            // G5 (src): forbid ha-store / ha_store penetration
            if line.contains("ha-store") || line.contains("ha_store") {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G5]: src/{}:{}: direct ha-store/ha_store reference is forbidden in ha-server; route through ha-runtime.",
                    rel, line_no
                ));
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn check_cargo_toml(content: &str, violations: &mut Vec<String>) {
    let mut section = String::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let in_prod_deps = section == "dependencies" || section.starts_with("dependencies.");
        if in_prod_deps && (line.contains("ha-store") || line.contains("ha_store")) {
            violations.push(format!(
                "COMPILE_GATE_VIOLATION [G5]: Cargo.toml:{}: direct `ha-store` dependency in [dependencies] is forbidden in ha-server.",
                line_no
            ));
        }
    }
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

fn contains_let_discard(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("let _ =") || trimmed.starts_with("let _=") || line.contains("let _ =")
}

fn extract_table_decl_name(line: &str) -> Option<&str> {
    let has_decl = line.contains("const ")
        || line.contains("static ")
        || line.contains("LazyLock<")
        || line.contains("OnceLock<")
        || line.contains("Lazy<");
    if !has_decl {
        return None;
    }
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &line[start..i];
            if ident.ends_with("_TABLE") && ident.len() > "_TABLE".len() {
                let rest = line[i..].trim_start();
                if rest.starts_with(':') {
                    return Some(ident);
                }
            }
        } else {
            i += 1;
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
