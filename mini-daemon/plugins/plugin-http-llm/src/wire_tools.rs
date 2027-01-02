//! Wire-safe tool name encoding/decoding and multi-turn message conversion
//! matching legacy `native_wire_encode.rs` / `native_sse_decode.rs` conventions.

use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(crate) enum LlmRole {
    System,
    Tool,
    Assistant,
    User,
}

// @table:protocols object=LlmRole module=plugin_http_llm dir=in
const LLM_ROLE_TABLE: &[(&str, LlmRole)] = &[
    ("system", LlmRole::System),
    ("tool", LlmRole::Tool),
    ("assistant", LlmRole::Assistant),
    ("user", LlmRole::User),
];

pub(crate) fn classify_llm_role(role: &str) -> Option<LlmRole> {
    plugin_common::find_rule(LLM_ROLE_TABLE, |(r, _)| *r == role)
        .ok()
        .flatten()
        .map(|(_, kind)| *kind)
}

/// Encode a canonical internal tool name into an upstream-safe identifier
/// matching `^[a-zA-Z0-9_-]+$` (`.` -> `__`, other non-allowed chars -> `_`).
pub fn encode_wire_tool_name(name: &str) -> String {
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

fn tool_call_name(tc: &Value) -> Option<&str> {
    tc.get("name")
        .or_else(|| tc.get("function").and_then(|f| f.get("name")))
        .and_then(Value::as_str)
}

fn tool_call_args_value(tc: &Value) -> Value {
    tc.get("arguments")
        .or_else(|| tc.get("function").and_then(|f| f.get("arguments")))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn args_to_object(val: Value) -> Value {
    match val {
        Value::Object(_) => val,
        Value::String(s) => match serde_json::from_str::<Value>(&s) {
            Ok(parsed @ Value::Object(_)) => parsed,
            Ok(other) => json!({ "raw": other }),
            Err(_) => json!({ "raw": s }),
        },
        other => json!({ "raw": other }),
    }
}

fn args_to_string(val: Value) -> String {
    match val {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

/// Build wire-name -> canonical-internal-name lookup map from outgoing tools
/// and historical assistant tool calls.
pub fn build_wire_tool_name_map(
    tools: Option<&Vec<Value>>,
    messages: &[Value],
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut register = |orig: &str| {
        if orig.is_empty() {
            return;
        }
        map.entry(orig.to_string()).or_insert_with(|| orig.to_string());
        let encoded = encode_wire_tool_name(orig);
        map.entry(encoded).or_insert_with(|| orig.to_string());
        if orig.contains('.') {
            map.entry(orig.replace('.', "_"))
                .or_insert_with(|| orig.to_string());
        }
    };
    if let Some(arr) = tools {
        for t in arr {
            if let Some(name) = tool_call_name(t) {
                register(name);
            }
        }
    }
    for msg in messages {
        let tcs = msg
            .get("toolCalls")
            .or_else(|| msg.get("tool_calls"))
            .and_then(Value::as_array);
        if let Some(arr) = tcs {
            for tc in arr {
                if let Some(name) = tool_call_name(tc) {
                    register(name);
                }
            }
        }
    }
    map
}

/// Decode a wire tool name returned by an upstream model back to canonical form.
pub fn decode_wire_tool_name(wire: &str, wire_to_internal: &BTreeMap<String, String>) -> String {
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
    trimmed.replace("__", ".")
}

/// Decode `name` in each tool call object inside a slice.
pub fn decode_tool_calls_in_slice(
    tool_calls: &mut [Value],
    wire_to_internal: &BTreeMap<String, String>,
) {
    for tc in tool_calls {
        if let Some(raw_name) = tc.get("name").and_then(Value::as_str).map(str::to_string) {
            let decoded = decode_wire_tool_name(&raw_name, wire_to_internal);
            tc["name"] = json!(decoded);
        }
    }
}

/// Decode `toolCalls[*].name` and `events[*].name` in a parsed SSE completion payload.
pub fn decode_tool_names_in_response(
    parsed: &mut Value,
    wire_to_internal: &BTreeMap<String, String>,
) {
    if let Some(arr) = parsed.get_mut("toolCalls").and_then(Value::as_array_mut) {
        decode_tool_calls_in_slice(arr, wire_to_internal);
    }
    if let Some(events) = parsed.get_mut("events").and_then(Value::as_array_mut) {
        decode_tool_calls_in_slice(events, wire_to_internal);
    }
}

fn push_anthropic_user_block(out: &mut Vec<Value>, block: Value) {
    if let Some(last) = out.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some("user") {
            let needs_upgrade = last.get("content").is_some_and(Value::is_string);
            if needs_upgrade {
                let prev = last
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut blocks = Vec::new();
                if !prev.is_empty() {
                    blocks.push(json!({ "type": "text", "text": prev }));
                }
                blocks.push(block);
                last["content"] = Value::Array(blocks);
            } else if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                arr.push(block);
            } else {
                last["content"] = json!([block]);
            }
            return;
        }
    }
    out.push(json!({ "role": "user", "content": [block] }));
}

/// Convert generic internal messages into Anthropic `/v1/messages` system parts and messages.
/// Merges consecutive `user` messages (and `tool` results following `user`) into ordered
/// `content` block arrays so strict Anthropic gateways never reject consecutive `user` roles.
pub fn convert_messages_to_anthropic(messages: &[Value]) -> (Vec<String>, Vec<Value>) {
    let mut sys_parts: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        match classify_llm_role(role) {
            Some(LlmRole::System) => {
                if !content.trim().is_empty() {
                    sys_parts.push(content.to_string());
                }
            }
            Some(LlmRole::Tool) => {
                let call_id = msg
                    .get("toolCallId")
                    .or_else(|| msg.get("tool_call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": call_id,
                    "content": content,
                });
                push_anthropic_user_block(&mut out, block);
            }
            Some(LlmRole::Assistant) => {
                let tcs = msg
                    .get("toolCalls")
                    .or_else(|| msg.get("tool_calls"))
                    .and_then(Value::as_array)
                    .filter(|arr| !arr.is_empty());
                if let Some(arr) = tcs {
                    let mut blocks = Vec::new();
                    if !content.is_empty() {
                        blocks.push(json!({ "type": "text", "text": content }));
                    }
                    for tc in arr {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
                        let name = tool_call_name(tc).unwrap_or("");
                        let input = args_to_object(tool_call_args_value(tc));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": encode_wire_tool_name(name),
                            "input": input,
                        }));
                    }
                    out.push(json!({ "role": "assistant", "content": blocks }));
                } else {
                    out.push(json!({ "role": "assistant", "content": content }));
                }
            }
            Some(LlmRole::User) => {
                if let Some(last) = out.last() {
                    if last.get("role").and_then(Value::as_str) == Some("user") {
                        if !content.is_empty() {
                            push_anthropic_user_block(
                                &mut out,
                                json!({ "type": "text", "text": content }),
                            );
                        }
                        continue;
                    }
                }
                out.push(json!({ "role": "user", "content": content }));
            }
            None => {
                out.push(json!({ "role": role, "content": content }));
            }
        }
    }
    (sys_parts, out)
}

/// Convert generic internal messages into OpenAI `/v1/chat/completions` wire messages.
pub fn convert_messages_to_chat_completions(messages: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        match classify_llm_role(role) {
            Some(LlmRole::Tool) => {
                let call_id = msg
                    .get("toolCallId")
                    .or_else(|| msg.get("tool_call_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": content,
                }));
            }
            Some(LlmRole::Assistant) => {
                let tcs = msg
                    .get("toolCalls")
                    .or_else(|| msg.get("tool_calls"))
                    .and_then(Value::as_array)
                    .filter(|arr| !arr.is_empty());
                if let Some(arr) = tcs {
                    let wire_calls: Vec<Value> = arr
                        .iter()
                        .map(|tc| {
                            let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
                            let name = tool_call_name(tc).unwrap_or("");
                            let args_str = args_to_string(tool_call_args_value(tc));
                            json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": encode_wire_tool_name(name),
                                    "arguments": args_str,
                                },
                            })
                        })
                        .collect();
                    let wire_content = if content.is_empty() {
                        Value::Null
                    } else {
                        json!(content)
                    };
                    out.push(json!({
                        "role": "assistant",
                        "content": wire_content,
                        "tool_calls": wire_calls,
                    }));
                } else {
                    out.push(json!({ "role": "assistant", "content": content }));
                }
            }
            _ => {
                out.push(json!({ "role": role, "content": content }));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_wire_tool_names_round_trip() {
        assert_eq!(encode_wire_tool_name("fs.op"), "fs__op");
        assert_eq!(encode_wire_tool_name("swarm.spawn"), "swarm__spawn");
        assert_eq!(encode_wire_tool_name("exec_command"), "exec_command");
        assert_eq!(encode_wire_tool_name("a:b/c"), "a_b_c");
        assert_eq!(encode_wire_tool_name(""), "tool");

        let tools = vec![
            json!({ "name": "fs.op" }),
            json!({ "name": "turn.end" }),
            json!({ "function": { "name": "swarm.spawn" } }),
            json!({ "name": "exec_command" }),
        ];
        let map = build_wire_tool_name_map(Some(&tools), &[]);
        assert_eq!(decode_wire_tool_name("fs__op", &map), "fs.op");
        assert_eq!(decode_wire_tool_name("fs_op", &map), "fs.op");
        assert_eq!(decode_wire_tool_name("swarm__spawn_2", &map), "swarm.spawn");
        assert_eq!(decode_wire_tool_name("exec_command", &map), "exec_command");
        assert_eq!(decode_wire_tool_name("unknown__tool", &map), "unknown.tool");
    }

    #[test]
    fn anthropic_and_chat_completions_message_conversion_encodes_tool_names() {
        let messages = vec![
            json!({ "role": "system", "content": "SYS" }),
            json!({ "role": "user", "content": "go" }),
            json!({
                "role": "assistant",
                "content": "calling",
                "toolCalls": [
                    { "id": "c1", "name": "fs.op", "arguments": "{\"op\":\"list\"}" },
                    { "id": "c2", "name": "turn.end", "arguments": { "summary": "done" } }
                ]
            }),
            json!({ "role": "tool", "toolCallId": "c1", "content": "r1" }),
            json!({ "role": "tool", "toolCallId": "c2", "content": "r2" }),
        ];

        let (sys, anth) = convert_messages_to_anthropic(&messages);
        assert_eq!(sys, vec!["SYS"]);
        assert_eq!(anth.len(), 3);
        assert_eq!(anth[1]["content"][0]["type"], "text");
        assert_eq!(anth[1]["content"][1]["name"], "fs__op");
        assert_eq!(anth[1]["content"][1]["input"], json!({ "op": "list" }));
        assert_eq!(anth[1]["content"][2]["name"], "turn__end");
        assert_eq!(anth[2]["role"], "user");
        assert_eq!(anth[2]["content"].as_array().expect("blocks").len(), 2);
        assert_eq!(anth[2]["content"][0]["tool_use_id"], "c1");
        assert_eq!(anth[2]["content"][1]["tool_use_id"], "c2");

        let chat = convert_messages_to_chat_completions(&messages);
        assert_eq!(chat.len(), 5);
        assert_eq!(chat[2]["tool_calls"][0]["function"]["name"], "fs__op");
        assert_eq!(chat[2]["tool_calls"][1]["function"]["name"], "turn__end");
        assert_eq!(chat[3]["tool_call_id"], "c1");
        assert_eq!(chat[4]["tool_call_id"], "c2");
    }

    #[test]
    fn anthropic_merges_consecutive_user_and_tool_after_user_into_ordered_blocks() {
        let messages = vec![
            json!({ "role": "system", "content": "SYS" }),
            json!({ "role": "user", "content": "<project-memory-reference>mem</project-memory-reference>" }),
            json!({ "role": "user", "content": "<historical-checkpoints-reference>cp</historical-checkpoints-reference>" }),
            json!({ "role": "user", "content": "do task" }),
            json!({ "role": "user", "content": "[Steering] adjust" }),
            json!({ "role": "tool", "toolCallId": "c-orphan", "content": "res" }),
        ];
        let (sys, anth) = convert_messages_to_anthropic(&messages);
        assert_eq!(sys, vec!["SYS"]);
        assert_eq!(anth.len(), 1, "consecutive user/tool messages must merge into one user message");
        let blocks = anth[0]["content"].as_array().expect("merged content array");
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0]["text"], "<project-memory-reference>mem</project-memory-reference>");
        assert_eq!(blocks[1]["text"], "<historical-checkpoints-reference>cp</historical-checkpoints-reference>");
        assert_eq!(blocks[2]["text"], "do task");
        assert_eq!(blocks[3]["text"], "[Steering] adjust");
        assert_eq!(blocks[4]["type"], "tool_result");
        assert_eq!(blocks[4]["tool_use_id"], "c-orphan");
    }
}
