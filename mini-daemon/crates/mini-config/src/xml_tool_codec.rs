//! Deterministic XML pseudo-tool call recovery and user-visible sanitization.
//!
//! Recovers encoded/canonical tool invocations accidentally emitted by models in plain
//! `model.text` (e.g. `<user__reply text="..."></user__reply>`,
//! `<turn__end><outcome>succeeded</outcome><result>...</result></turn__end>`,
//! `<invoke name="user__reply"><parameter name="text">...</parameter></invoke>`,
//! `<tool_call>{"name":"user__reply","arguments":{...}}</tool_call>`,
//! and `<goal_update title="...">...</goal_update>`), while skipping Markdown code
//! fences, inline backticks, and unknown HTML/XML tags.

use crate::tables::TOOL_SCHEMA_V2_MANIFEST;
use appsdk_table_engine::find_rule;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Maximum buffered trailing bytes for streaming XML pseudo-tool detection.
pub const MAX_PENDING_XML_TAG_BYTES: usize = 65_536;

/// One extracted goal/title update emitted via `<goal_update>` / `<task_goal>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedGoalUpdate {
    pub title: String,
    pub goal: String,
}

/// Output of [`extract_xml_tool_calls_from_text`].
#[derive(Debug, Clone, PartialEq)]
pub struct XmlToolExtraction {
    pub cleaned_text: String,
    pub tool_calls: Vec<Value>,
    pub goal_updates: Vec<ExtractedGoalUpdate>,
}

const XML_ENTITY_DECODE_TABLE: &[(&str, &str)] = &[
    ("&quot;", "\""),
    ("&apos;", "'"),
    ("&lt;", "<"),
    ("&gt;", ">"),
    ("&amp;", "&"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapperTagKind {
    ToolCall,
    Invoke,
    FunctionCalls,
}

const XML_WRAPPER_TAG_TABLE: &[(&str, WrapperTagKind)] = &[
    ("tool_call", WrapperTagKind::ToolCall),
    ("invoke", WrapperTagKind::Invoke),
    ("function_calls", WrapperTagKind::FunctionCalls),
];

const XML_GOAL_SLOT_TAGS: &[&str] = &["goal_update", "task_goal", "goal__update"];

const XML_PARAM_ELEMENT_TAGS: &[&str] = &["parameter", "arg"];

const XML_USER_REPLY_CANONICAL_TOOLS: &[&str] = &["user.reply", "user.present"];

#[derive(Debug, Clone, Copy)]
struct XmlArgAliasRule {
    tool: &'static str,
    raw_key: &'static str,
    canonical_key: &'static str,
}

const XML_ARG_ALIAS_TABLE: &[XmlArgAliasRule] = &[
    XmlArgAliasRule { tool: "turn.end", raw_key: "outcome", canonical_key: "status" },
    XmlArgAliasRule { tool: "turn.end", raw_key: "result", canonical_key: "summary" },
    XmlArgAliasRule { tool: "user.reply", raw_key: "message", canonical_key: "text" },
    XmlArgAliasRule { tool: "user.reply", raw_key: "content", canonical_key: "text" },
    XmlArgAliasRule { tool: "user.present", raw_key: "content", canonical_key: "text" },
    XmlArgAliasRule { tool: "user.present", raw_key: "message", canonical_key: "text" },
];

/// Build the full `wire/canonical/underscore -> canonical` lookup map from `TOOL_SCHEMA_V2_MANIFEST`.
pub fn build_known_tool_wire_map_from_manifest() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for spec in TOOL_SCHEMA_V2_MANIFEST {
        let name = spec.name;
        map.entry(name.to_string()).or_insert_with(|| name.to_string());
        if name.contains('.') {
            map.entry(name.replace('.', "__"))
                .or_insert_with(|| name.to_string());
            map.entry(name.replace('.', "_"))
                .or_insert_with(|| name.to_string());
        }
    }
    map
}

fn classify_wrapper_tag(tag: &str) -> Option<WrapperTagKind> {
    let lower = tag.to_ascii_lowercase();
    find_rule(XML_WRAPPER_TAG_TABLE, |(t, _)| *t == lower.as_str())
        .ok()
        .flatten()
        .map(|(_, k)| *k)
}

fn is_wrapper_tag(tag: &str) -> bool {
    classify_wrapper_tag(tag).is_some()
}

fn is_goal_slot_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    find_rule(XML_GOAL_SLOT_TAGS, |t| *t == lower.as_str())
        .ok()
        .flatten()
        .is_some()
}

fn is_user_reply_canonical(tool: &str) -> bool {
    find_rule(XML_USER_REPLY_CANONICAL_TOOLS, |t| *t == tool)
        .ok()
        .flatten()
        .is_some()
}

fn canonicalize_arg_key<'a>(tool: &str, raw_key: &'a str) -> &'a str {
    find_rule(XML_ARG_ALIAS_TABLE, |r| r.tool == tool && r.raw_key == raw_key)
        .ok()
        .flatten()
        .map(|r| r.canonical_key)
        .unwrap_or(raw_key)
}

fn is_tag_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

fn decode_xml_entities(raw: &str, decode_escapes: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let mut matched = None;
            if let Some(semi_rel) = bytes[i..].iter().take(8).position(|&b| b == b';') {
                let ent = &raw[i..=i + semi_rel];
                if let Ok(Some((_, repl))) =
                    find_rule(XML_ENTITY_DECODE_TABLE, |(k, _)| *k == ent)
                {
                    matched = Some((*repl, semi_rel + 1));
                }
            }
            if let Some((repl, len)) = matched {
                out.push_str(repl);
                i += len;
                continue;
            }
        }
        if decode_escapes && bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            match next {
                b'n' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                b'r' => {
                    out.push('\r');
                    i += 2;
                    continue;
                }
                b't' => {
                    out.push('\t');
                    i += 2;
                    continue;
                }
                b'"' => {
                    out.push('"');
                    i += 2;
                    continue;
                }
                b'\\' => {
                    out.push('\\');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Find the end offset of an opening tag starting at `start` (pointing to `<`).
/// Returns `(tag_name, attrs_slice, self_closing, end_offset_after_gt)`.
fn parse_opening_tag(text: &str, start: usize) -> Option<(&str, &str, bool, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let name_start = start + 1;
    if name_start >= bytes.len() || !bytes[name_start].is_ascii_alphabetic() {
        return None;
    }
    let mut i = name_start;
    while i < bytes.len() && is_tag_name_byte(bytes[i]) {
        i += 1;
    }
    let tag_name = &text[name_start..i];
    let attrs_start = i;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'>' {
            let mut attrs_end = i;
            let mut self_closing = false;
            if attrs_end > attrs_start && bytes[attrs_end - 1] == b'/' {
                self_closing = true;
                attrs_end -= 1;
            }
            let attrs = text[attrs_start..attrs_end].trim();
            return Some((tag_name, attrs, self_closing, i + 1));
        }
        i += 1;
    }
    None
}

fn parse_attributes(attrs: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        i = skip_ws(bytes, i);
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && is_tag_name_byte(bytes[i]) {
            i += 1;
        }
        let key = attrs[key_start..i].trim();
        if key.is_empty() {
            i += 1;
            continue;
        }
        i = skip_ws(bytes, i);
        if bytes.get(i) != Some(&b'=') {
            map.insert(key.to_string(), Value::Bool(true));
            continue;
        }
        i = skip_ws(bytes, i + 1);
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    break;
                }
                i += 1;
            }
            let raw = &attrs[val_start..i];
            if i < bytes.len() && bytes[i] == q {
                i += 1;
            }
            decode_xml_entities(raw, true)
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            decode_xml_entities(&attrs[val_start..i], false)
        };
        map.insert(key.to_string(), Value::String(val));
    }
    map
}

fn find_closing_tag(text: &str, from: usize, tag_name: &str) -> Option<(usize, usize)> {
    let needle = format!("</{tag_name}>");
    let lower_text = text[from..].to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let rel = lower_text.find(&lower_needle)?;
    let start = from + rel;
    let end = start + needle.len();
    Some((start, end))
}

fn parse_simple_child_elements(body: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel_lt) = body[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        if bytes.get(lt + 1) == Some(&b'/') {
            i = lt + 2;
            continue;
        }
        let Some((child_tag, child_attrs, self_closing, open_end)) = parse_opening_tag(body, lt)
        else {
            i = lt + 1;
            continue;
        };
        if self_closing {
            let attrs_map = parse_attributes(child_attrs);
            if let Some(name) = attrs_map.get("name").and_then(Value::as_str) {
                let val = attrs_map.get("value").cloned().unwrap_or(Value::String(String::new()));
                map.insert(name.to_string(), val);
            }
            i = open_end;
            continue;
        }
        let Some((close_start, close_end)) = find_closing_tag(body, open_end, child_tag) else {
            break;
        };
        let inner = decode_xml_entities(body[open_end..close_start].trim(), false);
        let attrs_map = parse_attributes(child_attrs);
        let child_lower = child_tag.to_ascii_lowercase();
        let is_named_param = find_rule(XML_PARAM_ELEMENT_TAGS, |t| *t == child_lower.as_str())
            .ok()
            .flatten()
            .is_some();
        if is_named_param {
            if let Some(name) = attrs_map.get("name").and_then(Value::as_str) {
                map.insert(name.to_string(), Value::String(inner));
            }
        } else {
            map.insert(child_tag.to_string(), Value::String(inner));
        }
        i = close_end;
    }
    map
}

fn normalize_tool_args(canonical_tool: &str, raw: Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in raw {
        let mapped = canonicalize_arg_key(canonical_tool, &k);
        out.entry(mapped.to_string()).or_insert(v);
    }
    out
}

fn resolve_known_tool(tag: &str, known_tool_map: &BTreeMap<String, String>) -> Option<String> {
    if let Some(found) = known_tool_map.get(tag) {
        return Some(found.clone());
    }
    let lower = tag.to_ascii_lowercase();
    if let Some(found) = known_tool_map.get(&lower) {
        return Some(found.clone());
    }
    None
}

fn parse_tool_body_and_attrs(
    canonical_tool: &str,
    attrs_map: Map<String, Value>,
    body: &str,
) -> Value {
    let trimmed = body.trim();
    let mut merged = attrs_map;
    if !trimmed.is_empty() {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            for (k, v) in obj {
                merged.entry(k).or_insert(v);
            }
        } else if trimmed.contains('<') {
            let children = parse_simple_child_elements(trimmed);
            if children.is_empty() {
                if is_user_reply_canonical(canonical_tool) {
                    merged
                        .entry("text".to_string())
                        .or_insert_with(|| Value::String(decode_xml_entities(trimmed, false)));
                }
            } else {
                for (k, v) in children {
                    merged.entry(k).or_insert(v);
                }
            }
        } else if is_user_reply_canonical(canonical_tool) {
            merged
                .entry("text".to_string())
                .or_insert_with(|| Value::String(decode_xml_entities(trimmed, false)));
        } else if canonical_tool == "turn.end" {
            merged
                .entry("summary".to_string())
                .or_insert_with(|| Value::String(decode_xml_entities(trimmed, false)));
        }
    }
    Value::Object(normalize_tool_args(canonical_tool, merged))
}

fn handle_wrapper_tag(
    wrapper_kind: WrapperTagKind,
    attrs_map: &Map<String, Value>,
    body: &str,
    known_tool_map: &BTreeMap<String, String>,
    out_calls: &mut Vec<Value>,
) {
    match wrapper_kind {
        WrapperTagKind::FunctionCalls => {
            let nested = extract_xml_tool_calls_from_text(body, known_tool_map);
            out_calls.extend(nested.tool_calls);
        }
        WrapperTagKind::ToolCall => {
            if let Ok(parsed) = serde_json::from_str::<Value>(body.trim()) {
                if let Some(raw_name) = parsed.get("name").and_then(Value::as_str) {
                    if let Some(canonical) = resolve_known_tool(raw_name, known_tool_map) {
                        let args_obj = parsed
                            .get("arguments")
                            .or_else(|| parsed.get("params"))
                            .or_else(|| parsed.get("input"))
                            .cloned()
                            .and_then(|v| match v {
                                Value::Object(m) => Some(m),
                                Value::String(s) => serde_json::from_str::<Value>(&s)
                                    .ok()
                                    .and_then(|pv| pv.as_object().cloned()),
                                _ => None,
                            })
                            .unwrap_or_default();
                        let id = format!("xmlcall-{}", out_calls.len() + 1);
                        out_calls.push(json!({
                            "id": id,
                            "name": canonical,
                            "arguments": Value::Object(normalize_tool_args(&canonical, args_obj)),
                        }));
                    }
                }
            }
        }
        WrapperTagKind::Invoke => {
            if let Some(raw_name) = attrs_map.get("name").and_then(Value::as_str) {
                if let Some(canonical) = resolve_known_tool(raw_name, known_tool_map) {
                    let args = parse_simple_child_elements(body);
                    let id = format!("xmlcall-{}", out_calls.len() + 1);
                    out_calls.push(json!({
                        "id": id,
                        "name": canonical,
                        "arguments": Value::Object(normalize_tool_args(&canonical, args)),
                    }));
                }
            }
        }
    }
}

fn parse_goal_slot_update(attrs_map: &Map<String, Value>, body: &str) -> Option<ExtractedGoalUpdate> {
    let mut merged = attrs_map.clone();
    let trimmed = body.trim();
    if !trimmed.is_empty() {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            for (k, v) in obj {
                merged.entry(k).or_insert(v);
            }
        } else if trimmed.contains('<') {
            for (k, v) in parse_simple_child_elements(trimmed) {
                merged.entry(k).or_insert(v);
            }
        } else {
            merged
                .entry("goal".to_string())
                .or_insert_with(|| Value::String(decode_xml_entities(trimmed, false)));
        }
    }
    let title = merged
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let goal = merged
        .get("goal")
        .or_else(|| merged.get("directive"))
        .or_else(|| merged.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if title.is_empty() && goal.is_empty() {
        None
    } else {
        Some(ExtractedGoalUpdate { title, goal })
    }
}

fn trim_blank_gap(out: &mut String) {
    while out.ends_with("\n\n\n") {
        out.pop();
    }
}

/// Extract XML pseudo-tool calls and `<goal_update>` slots from model text,
/// skipping Markdown fenced blocks and inline backticks.
pub fn extract_xml_tool_calls_from_text(
    text: &str,
    known_tool_map: &BTreeMap<String, String>,
) -> XmlToolExtraction {
    let mut cleaned = String::with_capacity(text.len());
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut goal_updates: Vec<ExtractedGoalUpdate> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_fence = false;
    let mut in_inline = false;
    let mut at_line_start = true;

    while i < bytes.len() {
        if !in_inline && at_line_start && text[i..].starts_with("```") {
            in_fence = !in_fence;
            cleaned.push_str("```");
            i += 3;
            at_line_start = false;
            continue;
        }
        if !in_fence && bytes[i] == b'`' {
            in_inline = !in_inline;
            cleaned.push('`');
            i += 1;
            at_line_start = false;
            continue;
        }
        if !in_fence && !in_inline && bytes[i] == b'<' {
            if let Some((tag_name, attrs_raw, self_closing, open_end)) = parse_opening_tag(text, i)
            {
                let goal_slot = is_goal_slot_tag(tag_name);
                let wrapper = is_wrapper_tag(tag_name);
                let canonical = if goal_slot || wrapper {
                    None
                } else {
                    resolve_known_tool(tag_name, known_tool_map)
                };
                if goal_slot || wrapper || canonical.is_some() {
                    let (body, end_pos) = if self_closing {
                        ("", open_end)
                    } else if let Some((close_start, close_end)) =
                        find_closing_tag(text, open_end, tag_name)
                    {
                        (&text[open_end..close_start], close_end)
                    } else {
                        // Incomplete/unclosed tag: leave untouched rather than eating text.
                        cleaned.push('<');
                        i += 1;
                        at_line_start = false;
                        continue;
                    };
                    let attrs_map = parse_attributes(attrs_raw);
                    if goal_slot {
                        if let Some(upd) = parse_goal_slot_update(&attrs_map, body) {
                            goal_updates.push(upd);
                        }
                    } else if let Some(wk) = classify_wrapper_tag(tag_name) {
                        handle_wrapper_tag(wk, &attrs_map, body, known_tool_map, &mut tool_calls);
                    } else if let Some(canon) = canonical {
                        let args = parse_tool_body_and_attrs(&canon, attrs_map, body);
                        let id = format!("xmlcall-{}", tool_calls.len() + 1);
                        tool_calls.push(json!({
                            "id": id,
                            "name": canon,
                            "arguments": args,
                        }));
                    }
                    trim_blank_gap(&mut cleaned);
                    i = end_pos;
                    at_line_start = false;
                    continue;
                }
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            at_line_start = ch == '\n';
            cleaned.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    let cleaned_trimmed = if tool_calls.is_empty() && goal_updates.is_empty() {
        text.to_string()
    } else {
        cleaned.trim().to_string()
    };

    XmlToolExtraction {
        cleaned_text: cleaned_trimmed,
        tool_calls,
        goal_updates,
    }
}

/// Sanitize assistant text right before delivering to users or SSE `assistant.delta`:
/// strips internal control tool tags and unwraps `user.reply`/`user.present` readable text.
pub fn sanitize_user_visible_text(raw: &str) -> String {
    if !raw.contains('<') {
        return raw.to_string();
    }
    let known = build_known_tool_wire_map_from_manifest();
    let extracted = extract_xml_tool_calls_from_text(raw, &known);
    if extracted.tool_calls.is_empty() && extracted.goal_updates.is_empty() {
        return raw.to_string();
    }
    let mut parts = Vec::new();
    if !extracted.cleaned_text.trim().is_empty() {
        parts.push(extracted.cleaned_text);
    }
    for tc in extracted.tool_calls {
        let name = tc.get("name").and_then(Value::as_str).unwrap_or("");
        if is_user_reply_canonical(name) {
            if let Some(t) = tc
                .get("arguments")
                .and_then(|a| a.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(t.to_string());
            }
        }
    }
    parts.join("\n\n")
}

/// Return the byte offset of the earliest incomplete opening XML pseudo-tool tag
/// (skipping Markdown code fences/inline backticks) so streaming SSE holds back only
/// genuine candidate pseudo-tool tags without delaying ordinary text.
pub fn potential_xml_tool_holdback_start(
    buf: &str,
    known_tool_map: &BTreeMap<String, String>,
) -> Option<usize> {
    let bytes = buf.as_bytes();
    let mut i = 0;
    let mut in_fence = false;
    let mut in_inline = false;
    let mut at_line_start = true;
    while i < bytes.len() {
        if !in_inline && at_line_start && buf[i..].starts_with("```") {
            in_fence = !in_fence;
            i += 3;
            at_line_start = false;
            continue;
        }
        if !in_fence && bytes[i] == b'`' {
            in_inline = !in_inline;
            i += 1;
            at_line_start = false;
            continue;
        }
        if !in_fence && !in_inline && bytes[i] == b'<' {
            let tail = &buf[i + 1..];
            if tail.is_empty() {
                return Some(i);
            }
            if !tail.starts_with('/') {
                let mut end = 0;
                for b in tail.bytes() {
                    if is_tag_name_byte(b) {
                        end += 1;
                    } else {
                        break;
                    }
                }
                if end > 0 {
                    let name_part = &tail[..end];
                    let lower = name_part.to_ascii_lowercase();
                    let wrapper_prefix = appsdk_table_engine::ordered(
                        XML_WRAPPER_TAG_TABLE,
                        |(k, _)| k.starts_with(&lower) || lower == *k,
                    )
                    .is_some();
                    let goal_prefix = appsdk_table_engine::ordered(
                        XML_GOAL_SLOT_TAGS,
                        |k| k.starts_with(&lower) || lower == *k,
                    )
                    .is_some();
                    let known_prefix = known_tool_map.keys().any(|k| {
                        let kl = k.to_ascii_lowercase();
                        kl.starts_with(&lower) || lower == kl
                    });
                    if wrapper_prefix || goal_prefix || known_prefix {
                        if end == tail.len() {
                            return Some(i);
                        }
                        let exact_match = resolve_known_tool(name_part, known_tool_map).is_some()
                            || is_wrapper_tag(name_part)
                            || is_goal_slot_tag(name_part);
                        if exact_match {
                            match parse_opening_tag(buf, i) {
                                Some((_, _, false, open_end)) => {
                                    if find_closing_tag(buf, open_end, name_part).is_none() {
                                        return Some(i);
                                    }
                                }
                                Some((_, _, true, _)) => return Some(i),
                                None => return Some(i),
                            }
                        }
                    }
                }
            }
        }
        if let Some(ch) = buf[i..].chars().next() {
            at_line_start = ch == '\n';
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    None
}

/// Incrementally strip completed XML pseudo-tool tags from a streaming buffer and return
/// the safe prefix that can be emitted immediately to live SSE consumers.
pub fn split_safe_stream_prefix(
    pending: &mut String,
    known_tool_map: &BTreeMap<String, String>,
    flush_all: bool,
) -> String {
    if pending.is_empty() {
        return String::new();
    }
    if pending.contains('<') {
        let extracted = extract_xml_tool_calls_from_text(pending, known_tool_map);
        if !extracted.tool_calls.is_empty() || !extracted.goal_updates.is_empty() {
            *pending = extracted.cleaned_text;
        }
    }
    if flush_all || pending.len() >= MAX_PENDING_XML_TAG_BYTES {
        return std::mem::take(pending);
    }
    match potential_xml_tool_holdback_start(pending, known_tool_map) {
        Some(0) => String::new(),
        Some(idx) => {
            let safe = pending[..idx].to_string();
            pending.drain(..idx);
            safe
        }
        None => std::mem::take(pending),
    }
}
