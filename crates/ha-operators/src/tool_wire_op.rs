//! Pure shared tool wire-name encoding/decoding helpers used independently by
//! protocol codecs (`codec_responses`, `codec_anthropic`) with zero cross-codec coupling.

use std::collections::BTreeMap;

/// Encodes dotted/non-conforming internal tool names (e.g. `file.read`, `code.search`) into
/// wire-compliant names matching `^[a-zA-Z0-9_-]+$` (`file__read`).
pub(crate) fn encode_codex_tool_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch == '.' {
            out.push_str("__");
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".to_string()
    } else {
        out
    }
}

/// Builds a wire-name -> canonical-internal-name lookup map for all declared tools and history calls.
pub(crate) fn build_wire_tool_name_map(
    tools: &[ha_types::ToolDefinition],
    messages: &[ha_types::ModelMessage],
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut register = |orig: &str| {
        if orig.is_empty() {
            return;
        }
        map.entry(orig.to_string()).or_insert_with(|| orig.to_string());
        let encoded = encode_codex_tool_name(orig);
        map.entry(encoded).or_insert_with(|| orig.to_string());
        if orig.contains('.') {
            let underscored = orig.replace('.', "_");
            map.entry(underscored).or_insert_with(|| orig.to_string());
        }
    };
    for t in tools {
        register(&t.name);
    }
    for m in messages {
        for c in &m.tool_calls {
            register(&c.name);
        }
    }
    map
}

/// Resolves an incoming wire tool name back to the declared canonical tool name.
pub(crate) fn decode_wire_tool_name(
    wire: &str,
    wire_to_internal: &BTreeMap<String, String>,
    allow_double_underscore_fallback: bool,
) -> String {
    let trimmed = wire.trim();
    if let Some(orig) = wire_to_internal.get(trimmed) {
        return orig.clone();
    }
    if let Some((base, suffix)) = trimmed.rsplit_once('_') {
        if !base.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(orig) = wire_to_internal.get(base) {
                return orig.clone();
            }
        }
    }
    if allow_double_underscore_fallback {
        trimmed.replace("__", ".")
    } else {
        trimmed.to_string()
    }
}
