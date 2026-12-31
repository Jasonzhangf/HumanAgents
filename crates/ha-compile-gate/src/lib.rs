//! Shared compile-time source scanner kernel for `ha-operators`, `ha-runtime`, and `ha-server`
//! build gates. Crate-specific build scripts declare only their rules and whitelists.

use std::fs;
use std::path::{Path, PathBuf};

pub mod ast_gate;
pub use ast_gate::*;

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
    compact.contains("_TABLE.iter().find(")
        || compact.contains("_TABLE.iter().find_map(")
        || compact.contains("_TABLE.iter().any(")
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

fn compact_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn patterns_first<'a>(haystack: &str, patterns: &'a [(&str, &'a str)]) -> Option<&'a str> {
    patterns
        .iter()
        .find(|(needle, _)| haystack.contains(needle))
        .map(|(_, label)| *label)
}

fn window_contains_any<'a>(
    lines: &[&str],
    start_idx: usize,
    patterns: &'a [(&str, &'a str)],
) -> Option<&'a str> {
    let window = collect_statement_window(lines, start_idx, 3);
    patterns_first(&compact_ws(&window), patterns)
}

/// G11a: forbids handwritten tool-name literal branches (`call.name == "..."`,
/// `match call.name.as_str()`, `matches!(tool_name, ...)`) outside declarative tables.
pub fn contains_handwritten_tool_name_branch(lines: &[&str], start_idx: usize) -> Option<&'static str> {
    if let Some(label) = window_contains_any(
        lines,
        start_idx,
        &[
            ("call.name==\"", "call.name == \"...\""),
            ("call.name!=\"", "call.name != \"...\""),
            ("tool_name==\"", "tool_name == \"...\""),
            ("tool_name!=\"", "tool_name != \"...\""),
            ("op_name==\"", "op_name == \"...\""),
            ("op_name!=\"", "op_name != \"...\""),
            ("row.name==\"", "row.name == \"...\""),
            ("row.name!=\"", "row.name != \"...\""),
            ("matchcall.name.as_str()", "match call.name.as_str()"),
            ("matchctx.call.name.as_str()", "match ctx.call.name.as_str()"),
            ("matchtool_name.as_str()", "match tool_name.as_str()"),
            ("matchop_name.as_str()", "match op_name.as_str()"),
            ("matches!(call.name", "matches!(call.name, ...)"),
            ("matches!(ctx.call.name", "matches!(ctx.call.name, ...)"),
            ("matches!(tool_name", "matches!(tool_name, ...)"),
            ("matches!(op_name", "matches!(op_name, ...)"),
        ],
    ) {
        return Some(label);
    }
    // Check `match call.name.as_str()` with spaces (since `compact_ws` collapses `match call`).
    let window = collect_statement_window(lines, start_idx, 3);
    let compact = compact_ws(&window);
    if window.contains("match ")
        && (compact.contains("matchcall.name.as_str()")
            || compact.contains("matchctx.call.name.as_str()")
            || compact.contains("matchtool_name")
            || compact.contains("matchop_name"))
    {
        return Some("match tool name");
    }
    None
}

/// G11b: forbids handwritten path/credential allowlists and bypass messages outside
/// `ha-operators::tool_ops::fs_sandbox::tables`.
pub fn contains_handwritten_path_permission_bypass(line: &str) -> Option<&'static str> {
    patterns_first(
        line,
        &[
            ("allowed_roots", "allowed_roots"),
            ("\".ssh\"", "\".ssh\""),
            ("\".aws\"", "\".aws\""),
            ("\".gnupg\"", "\".gnupg\""),
            ("\"~/.ssh\"", "\"~/.ssh\""),
            ("\"~/.aws\"", "\"~/.aws\""),
            ("\"~/.gnupg\"", "\"~/.gnupg\""),
            ("拒绝越界路径", "拒绝越界路径"),
            ("仅允许工作区", "仅允许工作区"),
        ],
    )
}

/// G11c: forbids handwritten role/permission comparisons in dispatch, plugins, and server routes.
pub fn contains_handwritten_role_permission_branch(
    lines: &[&str],
    start_idx: usize,
) -> Option<&'static str> {
    let line = lines.get(start_idx).copied().unwrap_or("");
    let compact_line = compact_ws(line);
    if let Some(label) = patterns_first(&compact_line, &[
        ("letis_ceo=", "let is_ceo = ..."),
        ("letis_explicit=", "let is_explicit = ..."),
        ("letis_orchestrator=", "let is_orchestrator = ..."),
        ("is_tech_master_role(", "is_tech_master_role(...)"),
        ("RoleSurfaceMask::", "RoleSurfaceMask::..."),
    ]) {
        return Some(label);
    }
    if let Some(label) = window_contains_any(lines, start_idx, &[
        ("==ConsoleAgentRole::", "== ConsoleAgentRole::..."),
        ("!=ConsoleAgentRole::", "!= ConsoleAgentRole::..."),
        ("==ha_types::ConsoleAgentRole::", "== ha_types::ConsoleAgentRole::..."),
        ("!=ha_types::ConsoleAgentRole::", "!= ha_types::ConsoleAgentRole::..."),
        ("==Some(SubagentRole::", "== Some(SubagentRole::...)"),
        ("!=Some(SubagentRole::", "!= Some(SubagentRole::...)"),
        ("==Some(ha_types::SubagentRole::", "== Some(ha_types::SubagentRole::...)"),
        ("!=Some(ha_types::SubagentRole::", "!= Some(ha_types::SubagentRole::...)"),
    ]) {
        return Some(label);
    }
    let window = collect_statement_window(lines, start_idx, 3);
    let compact = compact_ws(&window);
    if compact.contains("matches!(")
        && (compact.contains("ConsoleAgentRole::") || compact.contains("SubagentRole::"))
    {
        return Some("matches!(..., ConsoleAgentRole/SubagentRole::...)");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g11a_detects_handwritten_tool_name_branches_without_false_positives() {
        let bad = ["if call.name == \"read_image\" {"];
        assert!(contains_handwritten_tool_name_branch(&bad, 0).is_some());
        let bad_match = ["let d = match ctx.call.name.as_str() {"];
        assert!(contains_handwritten_tool_name_branch(&bad_match, 0).is_some());
        let bad_matches = ["let ok = matches!(tool_name, \"swarm.read\" | \"task.inspect\");"];
        assert!(contains_handwritten_tool_name_branch(&bad_matches, 0).is_some());
        let bad_row = ["let p = (row.name == \"checkpoint.op\").then(|| 1);"];
        assert!(contains_handwritten_tool_name_branch(&bad_row, 0).is_some());

        let good_table = ["rule.tool_name == call.name.as_str()"];
        assert!(contains_handwritten_tool_name_branch(&good_table, 0).is_none());
        let good_resolve = ["let bound = kernel_tool_catalog().resolve(call.name.as_str())?; "];
        assert!(contains_handwritten_tool_name_branch(&good_resolve, 0).is_none());
    }

    #[test]
    fn g11b_detects_hardcoded_path_allowlists() {
        assert!(contains_handwritten_path_permission_bypass("let allowed_roots = [ws];").is_some());
        assert!(contains_handwritten_path_permission_bypass("let bad = [\".ssh\"];").is_some());
        assert!(contains_handwritten_path_permission_bypass("Err(\"拒绝越界路径\".into())").is_some());
        assert!(contains_handwritten_path_permission_bypass("check_read_path_boundary(&ws, p, s)").is_none());
    }

    #[test]
    fn g11c_detects_handwritten_role_permission_branches() {
        let bad_eq = ["if target_role == ha_types::ConsoleAgentRole::Ceo {"];
        assert!(contains_handwritten_role_permission_branch(&bad_eq, 0).is_some());
        let bad_sub = ["if snap.policy_subagent_role() == Some(ha_types::SubagentRole::Reviewer) {"];
        assert!(contains_handwritten_role_permission_branch(&bad_sub, 0).is_some());
        let bad_matches = ["matches!(role, ConsoleAgentRole::Auditor | ConsoleAgentRole::Memory)"];
        assert!(contains_handwritten_role_permission_branch(&bad_matches, 0).is_some());
        let bad_tm = ["if !is_tech_master_role(role, sub) {"];
        assert!(contains_handwritten_role_permission_branch(&bad_tm, 0).is_some());
        let bad_mask = ["if !ha_config::RoleSurfaceMask::CUA_EXECUTORS.contains(mask) {"];
        assert!(contains_handwritten_role_permission_branch(&bad_mask, 0).is_some());
        let bad_is_ceo = ["let is_ceo = cap.charter_is_ceo;"];
        assert!(contains_handwritten_role_permission_branch(&bad_is_ceo, 0).is_some());

        let good = ["if cap.cua_desktop_exec {"];
        assert!(contains_handwritten_role_permission_branch(&good, 0).is_none());
    }
}
