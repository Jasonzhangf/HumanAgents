//! Deterministic hermetic echo and scripted multi-turn tool-call engine for `plugin-http-llm`.
//!
//! Supported triggers:
//! 1. `params.scriptedSteps`: array of `{ text?, reasoning?, toolCalls?, stopReason? }`,
//!    selected by counting prior `assistant` messages in `params.messages`.
//! 2. Inline prompt trigger `[[tool:<name>:<json_args>]]` (multiple markers allowed):
//!    - Before tool result (`last message role != "tool"`): emits structured `toolCalls`.
//!    - After tool result (`last message role == "tool"`): emits final summary text (and
//!      calls `turn.end` if `turn.end` is declared in `params.tools`).
//! 3. Plain prompt echo fallback: `[echo:<version>] <prompt>`.

use plugin_common::opt_str;
use serde_json::{json, Value};

pub fn extract_prompt_text(params: &Value) -> String {
    if let Some(prompt) = opt_str(params, "prompt") {
        return prompt.to_string();
    }
    if let Some(msgs) = params.get("messages").and_then(Value::as_array) {
        for msg in msgs.iter().rev() {
            if msg.get("role").and_then(Value::as_str) == Some("user") {
                if let Some(content) = msg.get("content").and_then(Value::as_str) {
                    if !content.trim().is_empty() {
                        return content.trim().to_string();
                    }
                }
            }
        }
        for msg in msgs.iter().rev() {
            if let Some(content) = msg.get("content").and_then(Value::as_str) {
                if !content.trim().is_empty() {
                    return content.trim().to_string();
                }
            }
        }
    }
    String::new()
}

fn has_tool_declared(params: &Value, tool_name: &str) -> bool {
    params
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|t| {
                t.get("name").and_then(Value::as_str) == Some(tool_name)
                    || t.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        == Some(tool_name)
            })
        })
}

fn parse_inline_tool_triggers(prompt: &str) -> Vec<Value> {
    let mut calls = Vec::new();
    let mut rest = prompt;
    let mut seq = 1u64;
    while let Some(start) = rest.find("[[tool:") {
        let after = &rest[start + 7..];
        let Some(end) = after.find("]]") else {
            break;
        };
        let body = &after[..end];
        if let Some((name, raw_args)) = body.split_once(':') {
            let tool_name = name.trim();
            if !tool_name.is_empty() {
                let args = serde_json::from_str::<Value>(raw_args.trim())
                    .unwrap_or_else(|_| json!({ "raw": raw_args.trim() }));
                calls.push(json!({
                    "id": format!("echo-call-{seq}"),
                    "name": tool_name,
                    "arguments": args,
                }));
                seq += 1;
            }
        }
        rest = &after[end + 2..];
    }
    calls
}

fn last_message_is_tool(params: &Value) -> (bool, String) {
    let Some(msgs) = params.get("messages").and_then(Value::as_array) else {
        return (false, String::new());
    };
    let Some(last) = msgs.last() else {
        return (false, String::new());
    };
    let is_tool = last.get("role").and_then(Value::as_str) == Some("tool");
    let content = last
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    (is_tool, content)
}

fn count_prior_assistant_turns(params: &Value) -> usize {
    params
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0)
}

fn build_events(text: &str, reasoning: &str, tool_calls: &[Value]) -> (Vec<String>, Vec<Value>) {
    let mut chunks = Vec::new();
    let mut events = Vec::new();
    if !reasoning.is_empty() {
        events.push(json!({ "type": "reasoning.delta", "delta": reasoning }));
    }
    if !text.is_empty() {
        for word in text.split_whitespace() {
            let piece = format!("{word} ");
            chunks.push(piece.clone());
            events.push(json!({ "type": "assistant.delta", "delta": piece }));
        }
    }
    for tc in tool_calls {
        events.push(json!({
            "type": "tool.started",
            "id": tc.get("id").cloned().unwrap_or(Value::Null),
            "name": tc.get("name").cloned().unwrap_or(Value::Null),
            "arguments": tc.get("arguments").cloned().unwrap_or_else(|| json!({})),
        }));
    }
    (chunks, events)
}

fn echo_usage(prompt_len: usize, output_len: usize) -> Value {
    let input_tokens = ((prompt_len / 4) as u64).max(1);
    let output_tokens = ((output_len / 4) as u64).max(1);
    json!({
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
    })
}

pub fn handle_echo_completion(params: &Value, version: &str, stream: bool) -> Value {
    let model = opt_str(params, "model").unwrap_or("echo-v1");
    let prompt = extract_prompt_text(params);
    let mode = if stream { "echo_stream" } else { "echo" };

    // 1. Explicit scripted multi-turn steps
    if let Some(steps) = params.get("scriptedSteps").and_then(Value::as_array) {
        if !steps.is_empty() {
            let idx = count_prior_assistant_turns(params).min(steps.len() - 1);
            let step = &steps[idx];
            let text = step
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let reasoning = step
                .get("reasoning")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool_calls = step
                .get("toolCalls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let stop_reason = step
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or(if tool_calls.is_empty() {
                    "stop"
                } else {
                    "tool_use"
                });
            let (chunks, events) = build_events(&text, &reasoning, &tool_calls);
            let usage = echo_usage(prompt.len(), text.len());
            return json!({
                "ok": true,
                "provider": "echo",
                "model": model,
                "pluginVersion": version,
                "mode": mode,
                "stepIndex": idx,
                "text": text,
                "reasoning": reasoning,
                "toolCalls": tool_calls,
                "stopReason": stop_reason,
                "usage": usage,
                "chunks": chunks,
                "events": events,
            });
        }
    }

    // 2. Inline [[tool:<name>:<json_args>]] trigger
    let triggers = parse_inline_tool_triggers(&prompt);
    let (after_tool, tool_output) = last_message_is_tool(params);
    if !triggers.is_empty() {
        if !after_tool {
            let reasoning = "Dispatching scripted tool call(s) from prompt trigger.".to_string();
            let (chunks, events) = build_events("", &reasoning, &triggers);
            let usage = echo_usage(prompt.len(), 32);
            return json!({
                "ok": true,
                "provider": "echo",
                "model": model,
                "pluginVersion": version,
                "mode": mode,
                "text": "",
                "reasoning": reasoning,
                "toolCalls": triggers,
                "stopReason": "tool_use",
                "usage": usage,
                "chunks": chunks,
                "events": events,
            });
        }
        let summary = format!("[echo:{version}] completed after tool result: {tool_output}");
        let mut final_calls = Vec::new();
        if has_tool_declared(params, "turn.end") {
            final_calls.push(json!({
                "id": "echo-end-1",
                "name": "turn.end",
                "arguments": { "summary": summary },
            }));
        }
        let stop_reason = if final_calls.is_empty() {
            "stop"
        } else {
            "tool_use"
        };
        let (chunks, events) = build_events(&summary, "", &final_calls);
        let usage = echo_usage(prompt.len(), summary.len());
        return json!({
            "ok": true,
            "provider": "echo",
            "model": model,
            "pluginVersion": version,
            "mode": mode,
            "text": summary,
            "reasoning": "",
            "toolCalls": final_calls,
            "stopReason": stop_reason,
            "usage": usage,
            "chunks": chunks,
            "events": events,
        });
    }

    // 3. Plain deterministic echo fallback
    let text = format!("[echo:{version}] {prompt}");
    let (chunks, events) = build_events(&text, "", &[]);
    let usage = echo_usage(prompt.len(), text.len());
    json!({
        "ok": true,
        "provider": "echo",
        "model": model,
        "pluginVersion": version,
        "mode": mode,
        "text": text,
        "reasoning": "",
        "toolCalls": [],
        "stopReason": "stop",
        "usage": usage,
        "chunks": chunks,
        "events": events,
    })
}
