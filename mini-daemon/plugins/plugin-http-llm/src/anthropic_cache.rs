//! Legacy-aligned Anthropic prompt caching planner (BP1–BP4, hard max 4 breakpoints).
//!
//! Breakpoint allocation policy matching `crates/ha-operators/src/wasm_chips/native_wire_encode.rs`:
//! 1. BP1: When `tools` is non-empty, attach `cache_control` to the last tool definition.
//! 2. BP2: When `tools` is non-empty, attach `cache_control` to the last system block (1 slot);
//!    when `tools` is empty, attach `cache_control` to every system block (up to 2 slots).
//! 3. BP3: Leading stable `user` message prefix boundary (stopping before any `assistant` message
//!    or volatile marker like `[Steering]`, `[Live Reminder]`, `<ephemeral-tail>`).
//! 4. BP4: Trailing cacheable message (skipping ephemeral tail markers) if strictly after BP3.

use serde_json::{json, Value};

const MAX_ANTHROPIC_BREAKPOINTS: usize = 4;

const VOLATILE_PREFIX_MARKERS: &[&str] = &[
    "[Steering]",
    "[Live Reminder]",
    "<ephemeral-tail>",
    "<inflight-project-tasks>",
    "<goal-patch-pointer>",
];

const EPHEMERAL_TAIL_MARKERS: &[&str] = &["<ephemeral-tail>", "[Live Reminder]"];

fn ephemeral_cc() -> Value {
    json!({ "type": "ephemeral" })
}

fn msg_text_preview(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn contains_any(haystack: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| haystack.contains(m))
}

fn msg_has_cacheable_content(msg: &Value) -> bool {
    match msg.get("content") {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(blocks)) => blocks.iter().any(|b| match b.get("type").and_then(Value::as_str) {
            Some("text") => b.get("text").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()),
            Some("tool_result") | Some("tool_use") | Some("image") => true,
            _ => false,
        }),
        _ => false,
    }
}

fn attach_cache_control_to_message(msg: &mut Value) -> bool {
    let cc = ephemeral_cc();
    let Some(obj) = msg.as_object_mut() else {
        return false;
    };
    match obj.get_mut("content") {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let text = s.clone();
            obj.insert(
                "content".to_string(),
                json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": cc,
                }]),
            );
            true
        }
        Some(Value::Array(blocks)) => {
            for block in blocks.iter_mut().rev() {
                if let Some(b_obj) = block.as_object_mut() {
                    let btype = b_obj.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(btype, "text" | "tool_result" | "tool_use" | "image") {
                        if btype == "text"
                            && b_obj
                                .get("text")
                                .and_then(Value::as_str)
                                .is_none_or(|t| t.trim().is_empty())
                        {
                            continue;
                        }
                        b_obj.insert("cache_control".to_string(), cc);
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// Build Anthropic `system` blocks from optional `systemBlocks: [shared_prefix, role_suffix]`,
/// falling back to a single block from `system` or joined `sys_parts`.
pub fn build_anthropic_system_blocks(params: &Value, sys_parts: &[String]) -> Vec<Value> {
    if let Some(arr) = params.get("systemBlocks").and_then(Value::as_array) {
        let blocks: Vec<Value> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(2)
            .map(|s| json!({ "type": "text", "text": s }))
            .collect();
        if !blocks.is_empty() {
            return blocks;
        }
    }
    if let Some(sys) = params
        .get("system")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return vec![json!({ "type": "text", "text": sys })];
    }
    if !sys_parts.is_empty() {
        return vec![json!({ "type": "text", "text": sys_parts.join("\n\n") })];
    }
    Vec::new()
}

fn block_has_cacheable_content(block: &Value) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.trim().is_empty()),
        Some("tool_result") | Some("tool_use") | Some("image") => true,
        _ => false,
    }
}

fn block_text_preview(block: &Value) -> &str {
    block.get("text").and_then(Value::as_str).unwrap_or("")
}

/// Attach BP3 inside leading `user` message(s) at block granularity so merged multi-block
/// `user` messages still pin `cache_control` on the last non-volatile block before `[Steering]`.
fn attach_bp3_in_user_prefix(messages: &mut [Value]) -> Option<(usize, Option<usize>)> {
    let mut candidate: Option<(usize, Option<usize>)> = None;
    for (idx, msg) in messages.iter().enumerate() {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" {
            continue;
        }
        if role != "user" {
            break;
        }
        match msg.get("content") {
            Some(Value::String(s)) => {
                if contains_any(s, VOLATILE_PREFIX_MARKERS) {
                    break;
                }
                if !s.trim().is_empty() {
                    candidate = Some((idx, None));
                }
            }
            Some(Value::Array(blocks)) => {
                let mut hit_volatile = false;
                let mut last_ok: Option<usize> = None;
                for (b_idx, block) in blocks.iter().enumerate() {
                    if contains_any(block_text_preview(block), VOLATILE_PREFIX_MARKERS) {
                        hit_volatile = true;
                        break;
                    }
                    if block_has_cacheable_content(block) {
                        last_ok = Some(b_idx);
                    }
                }
                if let Some(b_idx) = last_ok {
                    candidate = Some((idx, Some(b_idx)));
                }
                if hit_volatile {
                    break;
                }
            }
            _ => {}
        }
    }
    let (m_idx, b_opt) = candidate?;
    let ok = match b_opt {
        Some(b_idx) => {
            if let Some(b_obj) = messages[m_idx]
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .and_then(|arr| arr.get_mut(b_idx))
                .and_then(Value::as_object_mut)
            {
                b_obj.insert("cache_control".to_string(), ephemeral_cc());
                true
            } else {
                false
            }
        }
        None => attach_cache_control_to_message(&mut messages[m_idx]),
    };
    ok.then_some((m_idx, b_opt))
}

/// Apply up to 4 Anthropic `cache_control: {"type": "ephemeral"}` breakpoints across
/// `tools` (BP1), `system_blocks` (BP2), stable user prefix (BP3), and trailing message (BP4).
/// Returns total breakpoints attached (guaranteed `<= 4`).
pub fn apply_anthropic_bp1_bp4(
    system_blocks: &mut [Value],
    tools: &mut [Value],
    messages: &mut [Value],
) -> u8 {
    let mut used = 0usize;
    let has_tools = !tools.is_empty();

    // BP1: tail of tool definitions.
    if has_tools {
        if let Some(last_tool) = tools.last_mut().and_then(Value::as_object_mut) {
            last_tool.insert("cache_control".to_string(), ephemeral_cc());
            used += 1;
        }
    }

    // BP2: last system block when tools exist, otherwise every system block (up to 2).
    if !system_blocks.is_empty() {
        if has_tools {
            if let Some(last_sys) = system_blocks.last_mut().and_then(Value::as_object_mut) {
                if used < MAX_ANTHROPIC_BREAKPOINTS {
                    last_sys.insert("cache_control".to_string(), ephemeral_cc());
                    used += 1;
                }
            }
        } else {
            for blk in system_blocks.iter_mut() {
                if used >= MAX_ANTHROPIC_BREAKPOINTS {
                    break;
                }
                if let Some(obj) = blk.as_object_mut() {
                    obj.insert("cache_control".to_string(), ephemeral_cc());
                    used += 1;
                }
            }
        }
    }

    // BP3: leading stable user message prefix boundary (block-aware for merged user messages).
    let bp3_pos = if used < MAX_ANTHROPIC_BREAKPOINTS {
        let pos = attach_bp3_in_user_prefix(messages);
        if pos.is_some() {
            used += 1;
        }
        pos
    } else {
        None
    };

    // BP4: trailing cacheable message/block strictly after BP3 (never double-mark same block).
    if used < MAX_ANTHROPIC_BREAKPOINTS {
        for (idx, msg) in messages.iter_mut().enumerate().rev() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "system" {
                continue;
            }
            if let Some((b3_msg, b3_blk)) = bp3_pos {
                if idx < b3_msg {
                    break;
                }
                if idx == b3_msg {
                    let Some(b3_b_idx) = b3_blk else {
                        break;
                    };
                    if let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                        for b_idx in ((b3_b_idx + 1)..blocks.len()).rev() {
                            if contains_any(block_text_preview(&blocks[b_idx]), EPHEMERAL_TAIL_MARKERS) {
                                continue;
                            }
                            if block_has_cacheable_content(&blocks[b_idx]) {
                                if let Some(b_obj) = blocks[b_idx].as_object_mut() {
                                    if b_obj.get("cache_control").is_none() {
                                        b_obj.insert("cache_control".to_string(), ephemeral_cc());
                                        used += 1;
                                    }
                                }
                                break;
                            }
                        }
                    }
                    break;
                }
            }
            if contains_any(&msg_text_preview(msg), EPHEMERAL_TAIL_MARKERS) {
                continue;
            }
            if msg_has_cacheable_content(msg) && attach_cache_control_to_message(msg) {
                used += 1;
            }
            break;
        }
    }

    used as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bp1_bp4_budget_places_tools_system_prefix_and_tail_within_limit_of_4() {
        let mut sys = vec![
            json!({ "type": "text", "text": "CORE_IDENTITY" }),
            json!({ "type": "text", "text": "ROLE_INSTRUCTIONS" }),
        ];
        let mut tools = vec![
            json!({ "name": "read_file", "description": "r", "input_schema": { "type": "object" } }),
            json!({ "name": "turn.end", "description": "e", "input_schema": { "type": "object" } }),
        ];
        let mut msgs = vec![
            json!({ "role": "user", "content": "<project-memory-reference>m</project-memory-reference>" }),
            json!({ "role": "user", "content": "<historical-checkpoints-reference>cp</historical-checkpoints-reference>" }),
            json!({ "role": "assistant", "content": "working" }),
            json!({
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }]
            }),
        ];
        let used = apply_anthropic_bp1_bp4(&mut sys, &mut tools, &mut msgs);
        assert_eq!(used, 4);
        assert!(tools[0].get("cache_control").is_none());
        assert_eq!(tools[1]["cache_control"], json!({ "type": "ephemeral" }));
        assert!(sys[0].get("cache_control").is_none());
        assert_eq!(sys[1]["cache_control"], json!({ "type": "ephemeral" }));
        assert!(msgs[0]["content"].is_string());
        assert_eq!(msgs[1]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(msgs[3]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
    }

    #[test]
    fn empty_tools_caches_both_system_blocks_and_never_exceeds_4() {
        let mut sys = vec![
            json!({ "type": "text", "text": "CORE" }),
            json!({ "type": "text", "text": "ROLE" }),
        ];
        let mut tools: Vec<Value> = Vec::new();
        let mut msgs = vec![
            json!({ "role": "user", "content": "stable directive" }),
            json!({ "role": "assistant", "content": "reply" }),
            json!({ "role": "user", "content": "follow up" }),
        ];
        let used = apply_anthropic_bp1_bp4(&mut sys, &mut tools, &mut msgs);
        assert_eq!(used, 4);
        assert_eq!(sys[0]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(sys[1]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(msgs[0]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(msgs[2]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
    }

    #[test]
    fn volatile_marker_stops_bp3_advance() {
        let mut sys = vec![json!({ "type": "text", "text": "SYS" })];
        let mut tools = vec![json!({ "name": "read_file", "description": "r", "input_schema": { "type": "object" } })];
        let mut msgs = vec![
            json!({ "role": "user", "content": "stable directive" }),
            json!({ "role": "user", "content": "[Steering] change course" }),
            json!({ "role": "assistant", "content": "ack" }),
        ];
        let used = apply_anthropic_bp1_bp4(&mut sys, &mut tools, &mut msgs);
        assert_eq!(used, 4);
        assert_eq!(msgs[0]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
        assert!(msgs[1]["content"].is_string(), "volatile steering msg must not carry BP3");
        assert_eq!(msgs[2]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
    }

    #[test]
    fn merged_user_blocks_pin_bp3_before_steering_and_bp4_after_without_double_mark() {
        let mut sys = vec![json!({ "type": "text", "text": "SYS" })];
        let mut tools = vec![json!({ "name": "read_file", "description": "r", "input_schema": { "type": "object" } })];
        let mut msgs = vec![json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "<project-memory-reference>m</project-memory-reference>" },
                { "type": "text", "text": "stable directive" },
                { "type": "text", "text": "[Steering] pivot" }
            ]
        })];
        let used = apply_anthropic_bp1_bp4(&mut sys, &mut tools, &mut msgs);
        assert_eq!(used, 4);
        assert!(msgs[0]["content"][0].get("cache_control").is_none());
        assert_eq!(msgs[0]["content"][1]["cache_control"], json!({ "type": "ephemeral" }));
        assert_eq!(msgs[0]["content"][2]["cache_control"], json!({ "type": "ephemeral" }));
    }

    #[test]
    fn single_merged_user_with_only_one_stable_block_never_double_marks() {
        let mut sys = vec![json!({ "type": "text", "text": "SYS" })];
        let mut tools = vec![json!({ "name": "read_file", "description": "r", "input_schema": { "type": "object" } })];
        let mut msgs = vec![json!({
            "role": "user",
            "content": [{ "type": "text", "text": "only block" }]
        })];
        let used = apply_anthropic_bp1_bp4(&mut sys, &mut tools, &mut msgs);
        assert_eq!(used, 3);
        assert_eq!(msgs[0]["content"][0]["cache_control"], json!({ "type": "ephemeral" }));
    }
}
