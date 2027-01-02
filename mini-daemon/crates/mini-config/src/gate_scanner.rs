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
//! 6. G15 monotone per-file ratchet for hand-written multi-string branches (`matches!`, `match`, `||` chains)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Configuration passed by each crate's `build.rs`.
#[derive(Debug, Clone)]
pub struct GateConfig {
    pub crate_name: &'static str,
    pub max_file_loc: usize,
    pub max_total_prod_loc: Option<usize>,
    pub enforce_zero_control_flow: bool,
    pub enforce_no_wild_status_write: bool,
    pub g15_ratchet: &'static [(&'static str, usize)],
}

impl GateConfig {
    pub const fn standard(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: None,
            enforce_zero_control_flow: false,
            enforce_no_wild_status_write: false,
            g15_ratchet: &[],
        }
    }

    pub const fn operators(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: None,
            enforce_zero_control_flow: true,
            enforce_no_wild_status_write: false,
            g15_ratchet: &[],
        }
    }

    pub const fn rollback(crate_name: &'static str) -> Self {
        Self {
            crate_name,
            max_file_loc: 1_000,
            max_total_prod_loc: Some(300),
            enforce_zero_control_flow: false,
            enforce_no_wild_status_write: false,
            g15_ratchet: &[],
        }
    }

    pub const fn with_no_wild_status_write(mut self) -> Self {
        self.enforce_no_wild_status_write = true;
        self
    }

    pub const fn with_g15_ratchet(mut self, ratchet: &'static [(&'static str, usize)]) -> Self {
        self.g15_ratchet = ratchet;
        self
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

const STATUS_WRITE_EXEMPT: &[&str] = &["projection.rs", "boot_recovery.rs", "http/cua_mcp_routes.rs"];

fn contains_wild_status_write(line: &str) -> bool {
    let mut rest = line;
    while let Some(pos) = rest.find(".status") {
        let after = &rest[pos + ".status".len()..];
        if !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            if let Some(eq) = after.trim_start().strip_prefix('=') {
                if !eq.starts_with('=') && !eq.starts_with('>') { return true; }
            }
        }
        rest = after;
    }
    false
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

fn strip_comments_and_tests_preserve_strings(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let (mut pending_test, mut test_depth, mut depth, mut block_depth) = (false, None::<i32>, 0i32, 0usize);
    for raw in src.lines() {
        let (mut line, bytes, mut i, mut in_str, mut esc) = (String::with_capacity(raw.len()), raw.as_bytes(), 0, false, false);
        while i < bytes.len() {
            if block_depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' { block_depth += 1; i += 2; }
                else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' { block_depth -= 1; i += 2; }
                else { i += 1; }
                continue;
            }
            if in_str {
                let ch = raw[i..].chars().next().unwrap_or(' ');
                line.push(ch);
                if esc { esc = false; } else if ch == '\\' { esc = true; } else if ch == '"' { in_str = false; }
                i += ch.len_utf8();
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' { break; }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' { block_depth = 1; i += 2; continue; }
            let ch = raw[i..].chars().next().unwrap_or(' ');
            if ch == '"' { in_str = true; }
            line.push(ch);
            i += ch.len_utf8();
        }
        if raw.trim_start().starts_with("#[cfg(test)]") { pending_test = true; }
        let opens = line.bytes().filter(|b| *b == b'{').count() as i32;
        let closes = line.bytes().filter(|b| *b == b'}').count() as i32;
        if let Some(d) = test_depth {
            depth += opens - closes;
            if depth <= d { test_depth = None; }
            continue;
        }
        if pending_test {
            if opens > 0 {
                test_depth = Some(depth);
                depth += opens - closes;
                pending_test = false;
                if depth <= test_depth.unwrap_or(0) { test_depth = None; }
            }
            continue;
        }
        depth += opens - closes;
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn count_string_literals(s: &str) -> usize {
    let (bytes, mut i, mut count) = (s.as_bytes(), 0usize, 0usize);
    while i < bytes.len() {
        if let Some(next) = skip_quote_literal(bytes, i) {
            if bytes[i] == b'"' { count += 1; }
            i = next;
        } else {
            i += 1;
        }
    }
    count
}

fn is_string_match_arm(trimmed: &str) -> bool {
    if !trimmed.starts_with('"') {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            let rest = trimmed[i + 1..].trim_start();
            return rest.starts_with('|') || rest.starts_with("=>");
        }
        i += 1;
    }
    false
}

fn skip_quote_literal(bytes: &[u8], i: usize) -> Option<usize> {
    let len = bytes.len();
    if bytes[i] == b'"' {
        let mut j = i + 1;
        while j < len {
            if bytes[j] == b'\\' { j += 2; continue; }
            if bytes[j] == b'"' { return Some(j + 1); }
            j += 1;
        }
        return Some(len);
    }
    if bytes[i] == b'\'' && i + 2 < len {
        if bytes[i + 1] == b'\\' {
            if bytes[i + 2] == b'u' && i + 3 < len && bytes[i + 3] == b'{' {
                let mut j = i + 4;
                while j < len && bytes[j] != b'}' { j += 1; }
                return (j + 1 < len && bytes[j + 1] == b'\'').then_some(j + 2);
            }
            let close = if bytes[i + 2] == b'x' { i + 5 } else { i + 3 };
            return (close < len && bytes[close] == b'\'').then_some(close + 1);
        }
        if bytes[i + 2] == b'\'' && bytes[i + 1] != b'\'' { return Some(i + 3); }
    }
    None
}

fn scan_balanced_span(lines: &[&str], idx: usize, col: usize, open: u8, close: u8) -> (String, usize, usize) {
    let (mut out, mut depth) = (String::new(), 1i32);
    for (off, raw) in lines.iter().skip(idx).enumerate() {
        let bytes = raw.as_bytes();
        let mut i = if off == 0 { col } else { out.push('\n'); 0 };
        while i < bytes.len() {
            if let Some(next) = skip_quote_literal(bytes, i) {
                out.push_str(&raw[i..next.min(bytes.len())]);
                i = next;
                continue;
            }
            let b = bytes[i];
            if b == open { depth += 1; }
            else if b == close { depth -= 1; if depth == 0 { return (out, idx + off, i); } }
            let ch = raw[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, lines.len().saturating_sub(1), 0)
}

fn split_top_level_comma(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let (mut i, mut p, mut b, mut k) = (0usize, 0i32, 0i32, 0i32);
    while i < bytes.len() {
        if let Some(next) = skip_quote_literal(bytes, i) { i = next; continue; }
        match bytes[i] {
            b'(' => p += 1, b')' => p -= 1, b'{' => b += 1, b'}' => b -= 1, b'[' => k += 1, b']' => k -= 1,
            b',' if p == 0 && b == 0 && k == 0 => return Some((&s[..i], &s[i + 1..])),
            _ => {}
        }
        i += 1;
    }
    None
}

fn count_str_eq_checks(s: &str) -> usize {
    s.matches("== \"").count() + s.matches("eq_ignore_ascii_case(\"").count()
}

fn find_open_brace(lines: &[&str], idx: usize, start_col: usize) -> Option<(usize, usize)> {
    for (off, raw) in lines.iter().skip(idx).take(8).enumerate() {
        let bytes = raw.as_bytes();
        let mut i = if off == 0 { start_col } else { 0 };
        while i < bytes.len() {
            if let Some(next) = skip_quote_literal(bytes, i) { i = next; continue; }
            if bytes[i] == b'{' { return Some((idx + off, i)); }
            i += 1;
        }
    }
    None
}

fn count_string_match_arms(body: &str) -> usize {
    let (mut depth, mut arms) = (0i32, 0usize);
    for raw in body.lines() {
        let t = raw.trim();
        if depth == 0 && !t.is_empty() {
            if is_string_match_arm(t) || (t.starts_with('|') && count_string_literals(t) >= 1) {
                arms += 1;
            } else if t.split_once("=>").is_some_and(|(pat, _)| count_string_literals(pat) >= 2 && pat.contains('|')) {
                arms += 2;
            }
        }
        let bytes = raw.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if let Some(next) = skip_quote_literal(bytes, i) { i = next; continue; }
            if bytes[i] == b'{' { depth += 1; } else if bytes[i] == b'}' { depth -= 1; }
            i += 1;
        }
    }
    arms
}

fn collect_if_cond(lines: &[&str], idx: usize, start_col: usize) -> Option<(String, usize, usize)> {
    let (ob_line, ob_col) = find_open_brace(lines, idx, start_col)?;
    let mut cond = String::new();
    for cur in idx..=ob_line {
        let line = lines[cur];
        let s = if cur == idx && cur == ob_line { &line[start_col..ob_col] }
            else if cur == idx { &line[start_col..] }
            else if cur == ob_line { &line[..ob_col] }
            else { line };
        cond.push(' ');
        cond.push_str(s);
    }
    Some((cond, ob_line, ob_col))
}

fn find_else_if_after(lines: &[&str], cl: usize, cc: usize) -> Option<(usize, usize)> {
    let tail = &lines[cl][cc + 1..];
    if let Some(pos) = tail.trim_start().strip_prefix("else if ") {
        return Some((cl, lines[cl].len() - pos.len()));
    }
    if tail.trim().is_empty() {
        for next in cl + 1..lines.len() {
            let nt = lines[next].trim();
            if nt.is_empty() { continue; }
            return nt.strip_prefix("else if ").map(|pos| (next, lines[next].len() - pos.len()));
        }
    }
    None
}

fn compute_line_fn_names(lines: &[&str]) -> Vec<String> {
    let (mut out, mut depth) = (Vec::with_capacity(lines.len()), 0i32);
    let mut fn_stack: Vec<(i32, String)> = Vec::new();
    let mut pending_fn: Option<String> = None;
    for raw in lines {
        let toks: Vec<&str> = raw.trim().split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|x| !x.is_empty()).collect();
        if let Some(fp) = toks.iter().position(|x| *x == "fn") {
            let is_decl = toks[..fp].iter().all(|x| matches!(*x, "pub" | "crate" | "super" | "self" | "async" | "unsafe" | "const" | "extern" | "C" | "system"));
            if is_decl {
                if let Some(name) = toks.get(fp + 1).filter(|n| **n != "self") {
                    pending_fn = Some((*name).to_string());
                }
            }
        }
        let (bytes, mut i) = (raw.as_bytes(), 0usize);
        let mut assigned = fn_stack.last().map(|(_, n)| n.clone()).unwrap_or_else(|| "<module>".to_string());
        while i < bytes.len() {
            if let Some(next) = skip_quote_literal(bytes, i) { i = next; continue; }
            if bytes[i] == b';' && pending_fn.is_some() { pending_fn = None; }
            else if bytes[i] == b'{' {
                depth += 1;
                if let Some(name) = pending_fn.take() { assigned = name.clone(); fn_stack.push((depth, name)); }
            } else if bytes[i] == b'}' {
                while fn_stack.last().is_some_and(|(d, _)| *d >= depth) { fn_stack.pop(); }
                depth -= 1;
            }
            i += 1;
        }
        out.push(assigned);
    }
    out
}

pub(crate) fn detect_g15_multi_string_branches(lines: &[&str]) -> Vec<(usize, String)> {
    let fn_names = compute_line_fn_names(lines);
    let (mut visited_if, mut hits) = (BTreeSet::new(), Vec::new());
    for (idx, line) in lines.iter().enumerate() {
        let s = line.trim();
        if s.is_empty() { continue; }
        let fname = fn_names.get(idx).cloned().unwrap_or_else(|| "<module>".to_string());
        if let Some(pos) = line.find("matches!(") {
            let (inner, _, _) = scan_balanced_span(lines, idx, pos + "matches!(".len(), b'(', b')');
            if split_top_level_comma(&inner).is_some_and(|(_, pat)| count_string_literals(pat) >= 2) {
                hits.push((idx + 1, fname));
                continue;
            }
        }
        if !visited_if.contains(&idx) {
            let if_start = s.strip_prefix("if ")
                .or_else(|| s.strip_prefix("} else if "))
                .or_else(|| s.strip_prefix("else if "))
                .map(|rest| line.len() - rest.len());
            if let Some(col) = if_start {
                if let Some((cond, ob_line, ob_col)) = collect_if_cond(lines, idx, col) {
                    let (mut total, mut cur_ob) = (count_str_eq_checks(&cond), (ob_line, ob_col));
                    visited_if.insert(idx);
                    loop {
                        let (_, cb_line, cb_col) = scan_balanced_span(lines, cur_ob.0, cur_ob.1 + 1, b'{', b'}');
                        let Some((ei_line, ei_col)) = find_else_if_after(lines, cb_line, cb_col) else { break };
                        visited_if.insert(ei_line);
                        let Some((econd, eob_line, eob_col)) = collect_if_cond(lines, ei_line, ei_col) else { break };
                        total += count_str_eq_checks(&econd);
                        cur_ob = (eob_line, eob_col);
                    }
                    if total >= 2 { hits.push((idx + 1, fname)); continue; }
                }
            }
        }
        if (s.contains("== \"") || s.contains("eq_ignore_ascii_case(\"")) && (s.starts_with("let ") || s.starts_with("return ")) {
            let next = lines.get(idx + 1).map(|l| l.trim()).unwrap_or("");
            if (s.contains("||") || next.starts_with("||")) && count_str_eq_checks(&format!("{s} {next}")) >= 2 {
                hits.push((idx + 1, fname));
                continue;
            }
        }
        if s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|t| t == "match") {
            let mpos = line.find("match").map(|p| p + 5).unwrap_or(0);
            if let Some((ob_line, ob_col)) = find_open_brace(lines, idx, mpos) {
                let (body, _, _) = scan_balanced_span(lines, ob_line, ob_col + 1, b'{', b'}');
                if count_string_match_arms(&body) >= 2 { hits.push((idx + 1, fname)); }
            }
        }
    }
    hits
}

#[cfg(test)]
pub(crate) fn detect_g15_multi_string_branch_lines(lines: &[&str]) -> Vec<usize> {
    detect_g15_multi_string_branches(lines).into_iter().map(|(l, _)| l).collect()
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

        let rel = file
            .strip_prefix(src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if rel != "gate_scanner.rs" && !rel.ends_with("_tests.rs") {
            let g15_src = strip_comments_and_tests_preserve_strings(&raw);
            let g15_lines: Vec<&str> = g15_src.lines().collect();
            let g15_hits = detect_g15_multi_string_branches(&g15_lines);
            let mut by_fn: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (line_no, fn_name) in g15_hits {
                by_fn.entry(format!("{rel}::{fn_name}")).or_default().push(line_no);
            }
            for (key, hit_lines) in by_fn {
                let allowed = cfg
                    .g15_ratchet
                    .iter()
                    .find(|(p, _)| *p == key)
                    .map(|(_, n)| *n)
                    .unwrap_or(0);
                if hit_lines.len() > allowed {
                    violations.push(GateViolation {
                        file: file.clone(),
                        line: hit_lines.first().copied().unwrap_or(1),
                        rule: "G15_HANDWRITTEN_STRING_BRANCH",
                        detail: format!(
                            "{key}: {} multi-string branch(es) exceed G15 ratchet limit {allowed} (lines {:?})",
                            hit_lines.len(),
                            hit_lines
                        ),
                    });
                }
            }
        }

        let check_status_write =
            cfg.enforce_no_wild_status_write && !STATUS_WRITE_EXEMPT.contains(&rel.as_str());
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
            if check_status_write && contains_wild_status_write(line) {
                violations.push(GateViolation {
                    file: file.clone(),
                    line: line_no,
                    rule: "G_NO_WILD_STATUS_WRITE",
                    detail: "forbidden direct `.status =` write outside projection/boot_recovery/cua_mcp_routes".to_string(),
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

    #[test]
    fn detects_g15_multi_string_branches() {
        let sample = [
            "if matches!(op, \"a\" | \"b\") {",
            "    return;",
            "}",
            "if name == \"x\" || name == \"y\" {",
            "    return;",
            "}",
            "match kind {",
            "    \"one\" => 1,",
            "    \"two\" => 2,",
            "    _ => 0,",
            "}",
        ];
        assert_eq!(detect_g15_multi_string_branch_lines(&sample), vec![1, 4, 7]);
    }

    #[test]
    fn detects_g15_balanced_matches_multiline_match_if_chain_and_fn_names() {
        let sample = [
            "fn parse_ops(raw: &str, kind: &str, tag: &str) -> usize {",
            "    let a = matches!(raw.trim().as_str(),",
            "        \"alpha\"",
            "        | \"beta\"",
            "        | \"gamma\"",
            "    );",
            "    let b = match kind.trim() {",
            "        \"one\" => {",
            "            if a { 1 } else { 0 }",
            "        }",
            "        \"two\" => {",
            "            2",
            "        }",
            "        _ => 0,",
            "    };",
            "    if tag == \"x\" {",
            "        b + 1",
            "    } else if tag == \"y\" {",
            "        b + 2",
            "    } else if tag == \"z\" {",
            "        b + 3",
            "    } else {",
            "        b",
            "    }",
            "}",
        ];
        assert_eq!(
            detect_g15_multi_string_branches(&sample),
            vec![
                (2, "parse_ops".to_string()),
                (7, "parse_ops".to_string()),
                (16, "parse_ops".to_string()),
            ]
        );
    }

    #[test]
    fn detects_wild_status_write_only_on_assignment() {
        assert!(contains_wild_status_write("t.status = st;"));
        assert!(contains_wild_status_write("if a == b { task.status=TaskStatus::Queued; }"));
        assert!(!contains_wild_status_write("if t.status == TaskStatus::Queued {}"));
        assert!(!contains_wild_status_write("t.status != x && t.status_code = 200;"));
        assert!(!contains_wild_status_write("t.status => ok"));
    }
}
