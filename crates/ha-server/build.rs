use std::fs;
use std::path::{Path, PathBuf};

// Existing CLI argument/subcommand dispatch tables in main.rs (non-business CLI routing).
const ALLOWED_SERVER_CLI_TABLES: &[&str] = &[
    "CLI_CONFIG_FLAG_TABLE",
    "SERVER_CLI_COMMAND_TABLE",
    "DAEMON_CLI_SUBCOMMAND_TABLE",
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

        for (idx, line) in prod.lines().enumerate() {
            let line_no = idx + 1;

            // G1: forbid bypassing table engine
            if line.contains("_TABLE.iter().find(")
                || line.contains("_TABLE.iter().find_map(")
                || line.contains("_TABLE.iter().any(")
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel, line_no
                ));
            }

            // G2: forbid business decision tables in ha-server
            if let Some(table_name) = extract_const_table_decl(line) {
                if !ALLOWED_SERVER_CLI_TABLES.contains(&table_name) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G2]: src/{}:{}: decision table `const {}` is forbidden in ha-server; sink it into ha-operators.",
                        rel, line_no, table_name
                    ));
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

fn extract_const_table_decl(line: &str) -> Option<&str> {
    let pos = line.find("const ")?;
    if pos > 0 {
        let prev = line.as_bytes()[pos - 1];
        if !prev.is_ascii_whitespace() {
            return None;
        }
    }
    let rest = line[pos + "const ".len()..].trim_start();
    let ident_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if ident_len == 0 {
        return None;
    }
    let ident = &rest[..ident_len];
    if ident.ends_with("_TABLE") {
        Some(ident)
    } else {
        None
    }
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
