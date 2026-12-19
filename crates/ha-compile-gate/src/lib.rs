//! Shared compile-time source scanner kernel for `ha-operators`, `ha-runtime`, and `ha-server`
//! build gates. Crate-specific build scripts declare only their rules and whitelists.

use std::fs;
use std::path::{Path, PathBuf};

pub fn contains_let_discard(line: &str) -> bool {
    let trimmed = line.trim_start();
    let starts_discard = trimmed.strip_prefix("let _").is_some_and(|rest| {
        rest.trim_start().starts_with('=')
    });
    if starts_discard {
        return true;
    }
    line.find("let _").is_some_and(|pos| {
        line[pos + "let _".len()..].trim_start().starts_with('=')
    })
}

pub fn collect_statement_window(lines: &[&str], start_idx: usize, max_lines: usize) -> String {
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

pub fn contains_manual_table_scan(lines: &[&str], start_idx: usize) -> bool {
    if !lines.get(start_idx).map(|l| l.contains("_TABLE")).unwrap_or(false) {
        return false;
    }
    let window = collect_statement_window(lines, start_idx, 4);
    let compact: String = window.chars().filter(|c| !c.is_whitespace()).collect();
    compact
        .match_indices("_TABLE.iter().")
        .any(|(idx, pat)| {
            let rest = &compact[idx + pat.len()..];
            rest.starts_with("find(") || rest.starts_with("find_map(") || rest.starts_with("any(")
        })
}

pub fn extract_table_decl_name(line: &str) -> Option<&str> {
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

pub fn contains_fn_decl(line: &str, fn_name: &str) -> bool {
    let needle = format!("fn {}", fn_name);
    if let Some(pos) = line.find(&needle) {
        let after = &line[pos + needle.len()..];
        let next = after.chars().next();
        matches!(next, Some('(' | '<' | ' ' | '\t'))
    } else {
        false
    }
}

pub fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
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

/// Strips `//` line comments and `/* ... */` block comments (preserving newlines and string
/// literals), then truncates at the first `#[cfg(test)]` attribute line so only production
/// code is scanned.
pub fn strip_comments_and_cfg_test(src: &str) -> String {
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
