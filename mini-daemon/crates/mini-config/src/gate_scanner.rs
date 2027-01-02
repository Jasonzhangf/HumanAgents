//! Shared build-time compile-gate scanner invoked by `build.rs` in every `mini-daemon` crate.
//!
//! Gated behind the `build-gate` Cargo feature so runtime dependencies on `mini-config`
//! remain strictly zero-I/O (`std::fs` is never compiled into normal library builds).
//!
//! Enforces:
//! 1. Single-file LOC <= 1,000 for every `.rs` file in the crate
//! 2. Optional total production LOC budget (e.g., <= 300 for `mini-rollback`)
//! 3. Zero silent error discards (`let _ =`)
//! 4. Zero manual table scans (`_TABLE.iter().find`, `_TABLE.iter().any`, etc.)
//! 5. Zero hand-written control flow (`if`, `match`, `for`, `while`) when enabled (`mini-operators/src/`)

use std::fs;
use std::path::{Path, PathBuf};

/// Configuration passed by each crate's `build.rs`.
#[derive(Debug, Clone)]
pub struct GateConfig {
    pub crate_name: &'static str,
    pub max_file_loc: usize,
    pub max_total_prod_loc: Option<usize>,
    pub enforce_zero_control_flow: bool,
}

impl GateConfig {
    pub const fn standard(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: None,
            enforce_zero_control_flow: false,
        }
    }

    pub const fn operators(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: None,
            enforce_zero_control_flow: true,
        }
    }

    pub const fn rollback(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: Some(300),
            enforce_zero_control_flow: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateViolation {
    pub file: PathBuf,
    pub line: usize,
    pub rule: &'static str,
    pub detail: String,
}

/// Collect all `.rs` files recursively under `dir`.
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

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// If `bytes[i..]` starts a Rust raw string (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`),
/// returns `Some((end_idx, embedded_newlines))`. Raw identifiers like `r#type` return `None`.
fn try_consume_raw_string(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    let len = bytes.len();
    if i > 0 && is_ident_byte(bytes[i - 1]) {
        return None;
    }
    let r_pos = if bytes[i] == b'r' {
        i
    } else if (bytes[i] == b'b' || bytes[i] == b'c') && i + 1 < len && bytes[i + 1] == b'r' {
        i + 1
    } else {
        return None;
    };
    let mut j = r_pos + 1;
    while j < len && bytes[j] == b'#' {
        j += 1;
    }
    if j >= len || bytes[j] != b'"' {
        return None;
    }
    let hashes = j - (r_pos + 1);
    j += 1; // skip opening '"'
    let mut newlines = 0usize;
    while j < len {
        if bytes[j] == b'\n' {
            newlines += 1;
            j += 1;
            continue;
        }
        if bytes[j] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && j + 1 + matched < len && bytes[j + 1 + matched] == b'#' {
                matched += 1;
            }
            if matched == hashes {
                return Some((j + 1 + hashes, newlines));
            }
        }
        j += 1;
    }
    Some((len, newlines))
}

/// If `src[i..]` starts a Rust character/byte-char literal (`'x'`, `'"'`, `'\''`, `'\x22'`, `'\u{22}'`),
/// returns `Some(end_idx)`. Lifetimes (`'a`, `'static`, `'_`) return `None`.
fn try_consume_char_literal(src: &str, bytes: &[u8], i: usize) -> Option<usize> {
    let len = bytes.len();
    if bytes.get(i).copied() != Some(b'\'') || i + 2 >= len {
        return None;
    }
    let next = bytes[i + 1];
    if next == b'\'' || next == b'\n' || next == b'\r' {
        return None;
    }
    if next == b'\\' {
        let esc = bytes.get(i + 2).copied()?;
        if esc == b'x' {
            return (i + 5 < len && bytes[i + 5] == b'\'').then_some(i + 6);
        }
        if esc == b'u' && bytes.get(i + 3).copied() == Some(b'{') {
            let mut j = i + 4;
            while j < len && bytes[j] != b'}' && bytes[j] != b'\n' {
                j += 1;
            }
            return (j + 1 < len && bytes[j] == b'}' && bytes[j + 1] == b'\'').then_some(j + 2);
        }
        return (i + 3 < len && bytes[i + 3] == b'\'').then_some(i + 4);
    }
    let ch = src[i + 1..].chars().next()?;
    let close = i + 1 + ch.len_utf8();
    (close < len && bytes[close] == b'\'').then_some(close + 1)
}

/// Strip `//` and `/* ... */` comments and string/char literal bodies while preserving line numbers,
/// then truncate at the first `#[cfg(test)]` line.
pub fn strip_comments_strings_and_tests(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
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
            out.push(if b == b'\n' { '\n' } else { ' ' });
            i += 1;
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
                out.push('"');
            } else if b == b'\n' {
                out.push('\n');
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
        if let Some((next_idx, newlines)) = try_consume_raw_string(bytes, i) {
            out.push_str("\"\"");
            for _ in 0..newlines {
                out.push('\n');
            }
            i = next_idx;
            continue;
        }
        if let Some(next_idx) = try_consume_char_literal(src, bytes, i) {
            out.push_str("''");
            i = next_idx;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        let Some(ch) = src[i..].chars().next() else {
            break;
        };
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

fn contains_let_discard(line: &str) -> bool {
    let mut rest = line;
    while let Some(pos) = rest.find("let _") {
        let after = &rest[pos + "let _".len()..];
        if after.trim_start().starts_with('=') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_table_suffix(token: &str) -> bool {
    token.ends_with("_TABLE")
        || token.ends_with("_RULES")
        || token.ends_with("_PERMISSIONS")
        || token.ends_with("_TRANSITIONS")
}

fn contains_manual_table_scan(lines: &[&str], idx: usize) -> bool {
    let Some(cur) = lines.get(idx) else {
        return false;
    };
    let has_table_ident = cur
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(has_table_suffix);
    if !has_table_ident {
        return false;
    }
    let trimmed = cur.trim();
    if trimmed.starts_with("for ") && trimmed.contains(" in ") {
        let after_in = trimmed.split_once(" in ").map(|(_, r)| r).unwrap_or("");
        if after_in
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(has_table_suffix)
        {
            return true;
        }
    }
    let end = (idx + 4).min(lines.len());
    let mut compact = String::new();
    for line in &lines[idx..end] {
        for ch in line.chars() {
            if !ch.is_whitespace() {
                compact.push(ch);
            }
        }
        if line.contains(';') {
            break;
        }
    }
    for suffix in ["_TABLE", "_RULES", "_PERMISSIONS", "_TRANSITIONS"] {
        for meth in [
            ".iter().find(",
            ".iter().find_map(",
            ".iter().any(",
            ".iter().position(",
            ".iter().filter(",
        ] {
            if compact.contains(&format!("{suffix}{meth}")) {
                return true;
            }
        }
    }
    false
}

fn contains_prod_panic(line: &str) -> bool {
    ["panic!(", "unreachable!(", "todo!(", "unimplemented!("]
        .iter()
        .any(|pat| line.contains(pat))
}

fn contains_prod_allow(line: &str) -> bool {
    line.contains("#[allow(")
}

fn detect_control_flow_keyword(line: &str) -> Option<&'static str> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("use ") {
        return None;
    }
    // Check standalone keyword tokens (`if`, `match`, `for`, `while`).
    // Note: allow `impl ... for ...` trait implementation lines.
    let tokens: Vec<&str> = trimmed
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();
    let is_impl_for = tokens.first().copied() == Some("impl");
    for kw in ["if", "match", "for", "while"] {
        if kw == "for" && is_impl_for {
            continue;
        }
        if tokens.contains(&kw) {
            return Some(kw);
        }
    }
    None
}

/// Scan `src_dir` and return all gate violations.
pub fn scan_crate(src_dir: &Path, cfg: &GateConfig) -> Vec<GateViolation> {
    let mut files = Vec::new();
    collect_rs_files(src_dir, &mut files);
    files.sort();

    let mut violations = Vec::new();
    let mut total_prod_loc = 0usize;

    for file in files {
        let Ok(raw) = fs::read_to_string(&file) else {
            continue;
        };
        let total_lines = raw.lines().count();
        if total_lines > cfg.max_file_loc {
            violations.push(GateViolation {
                file: file.clone(),
                line: total_lines,
                rule: "G_MAX_FILE_LOC",
                detail: format!("file has {total_lines} lines (limit {})", cfg.max_file_loc),
            });
        }

        let prod = strip_comments_strings_and_tests(&raw);
        let lines: Vec<&str> = prod.lines().collect();
        total_prod_loc += lines.len();

        for (idx, line) in lines.iter().enumerate() {
            let line_no = idx + 1;
            if contains_let_discard(line) {
                violations.push(GateViolation {
                    file: file.clone(),
                    line: line_no,
                    rule: "G_NO_SILENT_DISCARD",
                    detail: "forbidden `let _ =` error discard".to_string(),
                });
            }
            if contains_manual_table_scan(&lines, idx) {
                violations.push(GateViolation {
                    file: file.clone(),
                    line: line_no,
                    rule: "G_NO_MANUAL_TABLE_SCAN",
                    detail: "forbidden manual table scan (`_TABLE/_RULES/_PERMISSIONS/_TRANSITIONS`); use appsdk_table_engine".to_string(),
                });
            }
            if contains_prod_panic(line) {
                violations.push(GateViolation {
                    file: file.clone(),
                    line: line_no,
                    rule: "G_NO_PROD_PANIC",
                    detail: "forbidden `panic!/unreachable!/todo!/unimplemented!` in production code".to_string(),
                });
            }
            if contains_prod_allow(line) {
                violations.push(GateViolation {
                    file: file.clone(),
                    line: line_no,
                    rule: "G_NO_PROD_ALLOW",
                    detail: "forbidden `#[allow(...)]` suppression in production code".to_string(),
                });
            }
            if cfg.enforce_zero_control_flow {
                if let Some(kw) = detect_control_flow_keyword(line) {
                    violations.push(GateViolation {
                        file: file.clone(),
                        line: line_no,
                        rule: "G_ZERO_CONTROL_FLOW",
                        detail: format!("forbidden handwritten `{kw}` control flow in pure operators crate"),
                    });
                }
            }
        }
    }

    if let Some(limit) = cfg.max_total_prod_loc {
        if total_prod_loc > limit {
            violations.push(GateViolation {
                file: src_dir.to_path_buf(),
                line: total_prod_loc,
                rule: "G_MAX_TOTAL_PROD_LOC",
                detail: format!(
                    "{} production LOC {total_prod_loc} exceeds hard limit {limit}",
                    cfg.crate_name
                ),
            });
        }
    }

    violations
}

/// Entrypoint called from each crate's `build.rs`. Emits `cargo:rerun-if-changed` and panics on violation.
pub fn enforce_crate_gate(cfg: &GateConfig) {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let src_dir = PathBuf::from(&manifest_dir).join("src");
    println!("cargo:rerun-if-changed={}", src_dir.display());
    let violations = scan_crate(&src_dir, cfg);
    if !violations.is_empty() {
        let mut msg = format!(
            "[compile-gate] {} failed with {} violation(s):\n",
            cfg.crate_name,
            violations.len()
        );
        for v in &violations {
            msg.push_str(&format!(
                "  - [{}] {}:{} — {}\n",
                v.rule,
                v.file.display(),
                v.line,
                v.detail
            ));
        }
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_handles_char_literals_byte_chars_lifetimes_and_raw_strings() {
        let src = r####"
fn sample<'a>(input: &'a str, static_ref: &'static str) -> bool {
    let q = '"';
    let bq = b'"';
    let sq = '\'';
    let hex = '\x22';
    let uni = '\u{0022}';
    let raw_plain = r"contains ' and \";
    let raw_hashed = r#"line1 "quote"
#[cfg(test)]
line3"#;
    let raw_bytes = br##"bytes "# still inside"##;
    let _ = (q, bq, sq, hex, uni, raw_plain, raw_hashed, raw_bytes, input, static_ref);
    true
}

#[cfg(test)]
mod inner_tests {
    fn hidden() {
        let _ = 123;
    }
}
"####;
        let stripped = strip_comments_strings_and_tests(src);
        assert!(
            stripped.contains("fn sample<'a>(input: &'a str, static_ref: &'static str)"),
            "lifetimes must be preserved: {stripped}"
        );
        assert!(
            stripped.contains("let _ = (q, bq"),
            "code after '\"' and b'\"' must remain visible to scanner: {stripped}"
        );
        assert!(
            !stripped.contains("mod inner_tests"),
            "real #[cfg(test)] after '\"'/raw strings must truncate tests: {stripped}"
        );
        assert!(
            !stripped.contains("let _ = 123"),
            "test-only discard must be excluded: {stripped}"
        );
        assert!(
            stripped.lines().any(contains_let_discard),
            "production `let _ =` after '\"' must be caught"
        );
    }

    #[test]
    fn raw_identifier_is_not_treated_as_raw_string() {
        let src = "fn demo(r#type: &str) -> &str { r#type }\n";
        let stripped = strip_comments_strings_and_tests(src);
        assert!(stripped.contains("r#type"));
    }

    #[test]
    fn detects_manual_table_for_loops_suffixes_filter_panics_and_allows() {
        let sample = [
            "for r in FOO_TABLE { let x = r; }",
            "BAR_RULES.iter().find(|r| r.id == 1);",
            "BAZ_PERMISSIONS.iter().position(|r| r.ok);",
            "QUX_TRANSITIONS.iter().filter(|r| r.ok);",
            "panic!(\"boom\");",
            "#[allow(dead_code)]",
        ];
        assert!(contains_manual_table_scan(&sample, 0));
        assert!(contains_manual_table_scan(&sample, 1));
        assert!(contains_manual_table_scan(&sample, 2));
        assert!(contains_manual_table_scan(&sample, 3));
        assert!(contains_prod_panic(sample[4]));
        assert!(contains_prod_allow(sample[5]));
    }
}
