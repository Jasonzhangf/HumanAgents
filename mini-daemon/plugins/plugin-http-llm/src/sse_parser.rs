//! Stateful incremental SSE parser for `openai-responses`, `openai-chat-completions`,
//! and `anthropic-messages`.
//!
//! Parses complete lines as each HTTP body chunk arrives, immediately emitting
//! `{"kind":"reasoning","delta":"..."}` or `{"kind":"text","delta":"..."}` via the
//! caller-supplied callback while accumulating tool calls and token usage.

use crate::client_helpers::{classify_responses_output_item, ResponsesOutputItemKind};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum AnthropicSseEvent {
    MessageStart,
    ContentBlockStart,
    ContentBlockDelta,
    MessageDelta,
}

// @table:protocols object=AnthropicSseEvent module=plugin_http_llm dir=in
const ANTHROPIC_SSE_EVENT_TABLE: &[(&str, AnthropicSseEvent)] = &[
    ("message_start", AnthropicSseEvent::MessageStart),
    ("content_block_start", AnthropicSseEvent::ContentBlockStart),
    ("content_block_delta", AnthropicSseEvent::ContentBlockDelta),
    ("message_delta", AnthropicSseEvent::MessageDelta),
];

#[derive(Clone, Copy)]
enum ResponsesSseEvent {
    OutputTextDelta,
    Failed,
    ReasoningDelta,
    OutputItemAdded,
    FunctionCallArgsDelta,
    FunctionCallArgsDone,
    OutputItemDone,
    Completed,
}

// @table:protocols object=ResponsesSseEvent module=plugin_http_llm dir=in
const RESPONSES_SSE_EVENT_TABLE: &[(&str, ResponsesSseEvent)] = &[
    ("response.output_text.delta", ResponsesSseEvent::OutputTextDelta),
    ("response.failed", ResponsesSseEvent::Failed),
    ("error", ResponsesSseEvent::Failed),
    ("response.reasoning_summary_text.delta", ResponsesSseEvent::ReasoningDelta),
    ("response.reasoning.delta", ResponsesSseEvent::ReasoningDelta),
    ("response.output_item.added", ResponsesSseEvent::OutputItemAdded),
    ("response.function_call_arguments.delta", ResponsesSseEvent::FunctionCallArgsDelta),
    ("response.function_call_arguments.done", ResponsesSseEvent::FunctionCallArgsDone),
    ("response.output_item.done", ResponsesSseEvent::OutputItemDone),
    ("response.completed", ResponsesSseEvent::Completed),
    ("response.done", ResponsesSseEvent::Completed),
];

#[derive(Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    args_buf: String,
}

fn finalize_tool_calls(map: BTreeMap<usize, ToolCallAcc>) -> Vec<Value> {
    map.into_values()
        .map(|tc| {
            let args = serde_json::from_str::<Value>(&tc.args_buf)
                .unwrap_or_else(|_| json!({ "raw": tc.args_buf }));
            json!({ "id": tc.id, "name": tc.name, "arguments": args })
        })
        .collect()
}

pub struct SseStreamState {
    protocol: String,
    line_buf: Vec<u8>,
    pending_tag_buf: String,
    wire_to_internal: BTreeMap<String, String>,
    chunks: Vec<String>,
    events: Vec<Value>,
    text: String,
    reasoning: String,
    tool_map: BTreeMap<usize, ToolCallAcc>,
    usage: Value,
    stop_reason: String,
    upstream_error: Option<String>,
    stream_completed: bool,
}

impl SseStreamState {
    #[cfg(test)]
    pub fn new(protocol: impl Into<String>) -> Self {
        Self::with_tool_map(protocol, mini_config::build_known_tool_wire_map_from_manifest())
    }

    pub fn with_tool_map(
        protocol: impl Into<String>,
        wire_to_internal: BTreeMap<String, String>,
    ) -> Self {
        Self {
            protocol: protocol.into(),
            line_buf: Vec::new(),
            pending_tag_buf: String::new(),
            wire_to_internal,
            chunks: Vec::new(),
            events: Vec::new(),
            text: String::new(),
            reasoning: String::new(),
            tool_map: BTreeMap::new(),
            usage: json!({
                "inputTokens": 0,
                "outputTokens": 0,
                "cacheReadTokens": 0,
                "cacheWriteTokens": 0,
            }),
            stop_reason: "stop".to_string(),
            upstream_error: None,
            stream_completed: false,
        }
    }

    /// Returns true once a terminal SSE event (`response.completed`, `response.done`, or `[DONE]`) was parsed.
    pub fn is_completed(&self) -> bool {
        self.stream_completed
    }

    /// Feed raw HTTP chunk bytes; parses and emits deltas for every completed line immediately.
    pub fn push_bytes(&mut self, bytes: &[u8], on_delta: &mut impl FnMut(Value)) {
        self.line_buf.extend_from_slice(bytes);
        while let Some(pos) = self.line_buf.iter().position(|&b| b == b'\n') {
            let raw_line: Vec<u8> = self.line_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw_line);
            self.process_line(&line, on_delta);
        }
    }

    /// Flush any trailing unterminated line and return the normalized completion payload.
    pub fn finish(mut self, on_delta: &mut impl FnMut(Value)) -> Value {
        if !self.line_buf.is_empty() {
            let tail = std::mem::take(&mut self.line_buf);
            let line = String::from_utf8_lossy(&tail);
            self.process_line(&line, on_delta);
        }
        let leftover = mini_config::split_safe_stream_prefix(
            &mut self.pending_tag_buf,
            &self.wire_to_internal,
            true,
        );
        if !leftover.is_empty() {
            self.chunks.push(leftover.clone());
            self.events
                .push(json!({ "type": "assistant.delta", "delta": leftover }));
            on_delta(json!({ "kind": "text", "delta": leftover }));
        }
        let tool_calls = finalize_tool_calls(self.tool_map);
        json!({
            "text": self.text,
            "reasoning": self.reasoning,
            "toolCalls": tool_calls,
            "usage": self.usage,
            "stopReason": self.stop_reason,
            "streamCompleted": self.stream_completed,
            "upstreamError": self.upstream_error,
            "chunks": self.chunks,
            "events": self.events,
        })
    }

    fn emit_delta(
        &mut self,
        delta: &str,
        event_type: &str,
        kind: &str,
        is_text: bool,
        on_delta: &mut impl FnMut(Value),
    ) {
        if delta.is_empty() {
            return;
        }
        if is_text {
            self.text.push_str(delta);
            self.pending_tag_buf.push_str(delta);
            let safe = mini_config::split_safe_stream_prefix(
                &mut self.pending_tag_buf,
                &self.wire_to_internal,
                false,
            );
            if safe.is_empty() {
                return;
            }
            self.chunks.push(safe.clone());
            self.events.push(json!({ "type": event_type, "delta": safe }));
            on_delta(json!({ "kind": kind, "delta": safe }));
            return;
        }
        self.reasoning.push_str(delta);
        self.events.push(json!({ "type": event_type, "delta": delta }));
        on_delta(json!({ "kind": kind, "delta": delta }));
    }

    fn emit_text(&mut self, delta: &str, on_delta: &mut impl FnMut(Value)) {
        self.emit_delta(delta, "assistant.delta", "text", true, on_delta);
    }

    fn emit_reasoning(&mut self, delta: &str, on_delta: &mut impl FnMut(Value)) {
        self.emit_delta(delta, "reasoning.delta", "reasoning", false, on_delta);
    }

    fn process_line(&mut self, line: &str, on_delta: &mut impl FnMut(Value)) {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = data.trim();
        if payload.is_empty() || payload == "[DONE]" {
            if payload == "[DONE]" {
                self.stream_completed = true;
            }
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            return;
        };

        if self.protocol.contains("anthropic") {
            self.process_anthropic_event(&val, on_delta);
        } else if self.protocol.contains("responses") {
            self.process_openai_usage(&val);
            self.process_responses_event(&val, on_delta);
        } else {
            self.process_openai_usage(&val);
            self.process_chat_completions_event(&val, on_delta);
        }
    }

    fn process_openai_usage(&mut self, val: &Value) {
        if let Some(u) = val.get("usage") {
            self.usage["inputTokens"] = u
                .get("prompt_tokens")
                .or_else(|| u.get("input_tokens"))
                .cloned()
                .unwrap_or_else(|| self.usage["inputTokens"].clone());
            self.usage["outputTokens"] = u
                .get("completion_tokens")
                .or_else(|| u.get("output_tokens"))
                .cloned()
                .unwrap_or_else(|| self.usage["outputTokens"].clone());
            if let Some(cached) = u
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
            {
                self.usage["cacheReadTokens"] = cached.clone();
            }
        }
    }

    fn process_anthropic_event(&mut self, val: &Value, on_delta: &mut impl FnMut(Value)) {
        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        let event = plugin_common::find_rule(ANTHROPIC_SSE_EVENT_TABLE, |(k, _)| *k == kind)
            .ok()
            .flatten()
            .map(|(_, e)| *e);
        match event {
            Some(AnthropicSseEvent::MessageStart) => {
                if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                    self.usage["inputTokens"] = u.get("input_tokens").cloned().unwrap_or(json!(0));
                    self.usage["cacheReadTokens"] = u
                        .get("cache_read_input_tokens")
                        .cloned()
                        .unwrap_or(json!(0));
                    self.usage["cacheWriteTokens"] = u
                        .get("cache_creation_input_tokens")
                        .cloned()
                        .unwrap_or(json!(0));
                }
            }
            Some(AnthropicSseEvent::ContentBlockStart) => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = val.get("content_block") {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        self.events
                            .push(json!({ "type": "tool.started", "id": id, "name": name }));
                        self.tool_map.insert(
                            idx,
                            ToolCallAcc {
                                id,
                                name,
                                args_buf: String::new(),
                            },
                        );
                    }
                }
            }
            Some(AnthropicSseEvent::ContentBlockDelta) => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta") {
                    if let Some(t) = delta.get("text").and_then(Value::as_str) {
                        self.emit_text(t, on_delta);
                    } else if let Some(th) = delta.get("thinking").and_then(Value::as_str) {
                        self.emit_reasoning(th, on_delta);
                    } else if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                        self.tool_map.entry(idx).or_default().args_buf.push_str(part);
                    }
                }
            }
            Some(AnthropicSseEvent::MessageDelta) => {
                if let Some(sr) = val
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.stop_reason = sr.to_string();
                }
                if let Some(u) = val.get("usage") {
                    self.usage["outputTokens"] = u
                        .get("output_tokens")
                        .cloned()
                        .unwrap_or_else(|| self.usage["outputTokens"].clone());
                }
            }
            None => {}
        }
    }

    fn process_responses_event(&mut self, val: &Value, on_delta: &mut impl FnMut(Value)) {
        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        let event = plugin_common::find_rule(RESPONSES_SSE_EVENT_TABLE, |(k, _)| *k == kind)
            .ok()
            .flatten()
            .map(|(_, e)| *e);
        match event {
            Some(ResponsesSseEvent::OutputTextDelta) => {
                // Skip sub2api whitespace placeholder frames emitted before real output or errors.
                if val.get("sub2api_placeholder").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                if let Some(d) = val.get("delta").and_then(Value::as_str) {
                    self.emit_text(d, on_delta);
                }
            }
            Some(ResponsesSseEvent::Failed) => {
                let msg = val
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .or_else(|| val.get("error").and_then(|e| e.get("message")))
                    .or_else(|| val.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream responses stream failed");
                self.upstream_error = Some(msg.to_string());
            }
            Some(ResponsesSseEvent::ReasoningDelta) => {
                if let Some(d) = val.get("delta").and_then(Value::as_str) {
                    self.emit_reasoning(d, on_delta);
                }
            }
            Some(ResponsesSseEvent::OutputItemAdded) => {
                if let Some(item) = val.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let idx =
                            val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        self.events
                            .push(json!({ "type": "tool.started", "id": id, "name": name }));
                        self.tool_map.insert(
                            idx,
                            ToolCallAcc {
                                id,
                                name,
                                args_buf: String::new(),
                            },
                        );
                    }
                }
            }
            Some(ResponsesSseEvent::FunctionCallArgsDelta) => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(d) = val.get("delta").and_then(Value::as_str) {
                    self.tool_map.entry(idx).or_default().args_buf.push_str(d);
                }
            }
            Some(ResponsesSseEvent::FunctionCallArgsDone) => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_map.entry(idx).or_default();
                if let Some(id) = val.get("call_id").and_then(Value::as_str) {
                    if entry.id.is_empty() {
                        entry.id = id.to_string();
                    }
                }
                if let Some(name) = val.get("name").and_then(Value::as_str) {
                    if entry.name.is_empty() {
                        entry.name = name.to_string();
                    }
                }
                if let Some(args) = val.get("arguments").and_then(Value::as_str) {
                    entry.args_buf = args.to_string();
                }
            }
            Some(ResponsesSseEvent::OutputItemDone) => {
                if let Some(item) = val.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let idx =
                            val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let entry = self.tool_map.entry(idx).or_default();
                        if let Some(id) = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                        {
                            if entry.id.is_empty() {
                                entry.id = id.to_string();
                            }
                        }
                        if let Some(name) = item.get("name").and_then(Value::as_str) {
                            if entry.name.is_empty() {
                                entry.name = name.to_string();
                            }
                        }
                        if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                            if entry.args_buf.is_empty() {
                                entry.args_buf = args.to_string();
                            }
                        }
                    }
                }
            }
            Some(ResponsesSseEvent::Completed) => {
                self.stream_completed = true;
                if let Some(resp) = val.get("response") {
                    if let Some(u) = resp.get("usage") {
                        self.usage["inputTokens"] = u
                            .get("input_tokens")
                            .cloned()
                            .unwrap_or_else(|| self.usage["inputTokens"].clone());
                        self.usage["outputTokens"] = u
                            .get("output_tokens")
                            .cloned()
                            .unwrap_or_else(|| self.usage["outputTokens"].clone());
                        if let Some(cached) = u
                            .get("input_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                        {
                            self.usage["cacheReadTokens"] = cached.clone();
                        }
                    }
                    if self.text.is_empty() {
                        if let Some(ot) = resp.get("output_text").and_then(Value::as_str) {
                            self.emit_text(ot, on_delta);
                        }
                    }
                    if let Some(outputs) = resp.get("output").and_then(Value::as_array) {
                        for (idx, item) in outputs.iter().enumerate() {
                            let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
                            match classify_responses_output_item(itype) {
                                Some(ResponsesOutputItemKind::FunctionCall) if self.tool_map.is_empty() => {
                                    let id = item
                                        .get("call_id")
                                        .or_else(|| item.get("id"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let name = item
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    let args = item
                                        .get("arguments")
                                        .and_then(Value::as_str)
                                        .unwrap_or("{}")
                                        .to_string();
                                    self.tool_map.insert(
                                        idx,
                                        ToolCallAcc {
                                            id,
                                            name,
                                            args_buf: args,
                                        },
                                    );
                                }
                                Some(ResponsesOutputItemKind::Message) if self.text.is_empty() => {
                                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                        for part in parts {
                                            if let Some(t) = part.get("text").and_then(Value::as_str) {
                                                self.emit_text(t, on_delta);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if !self.tool_map.is_empty() {
                    self.stop_reason = "tool_use".to_string();
                }
            }
            None => {}
        }
    }

    fn process_chat_completions_event(
        &mut self,
        val: &Value,
        on_delta: &mut impl FnMut(Value),
    ) {
        if let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                self.stop_reason = fr.to_string();
            }
            if let Some(delta) = choice.get("delta") {
                if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
                    self.emit_reasoning(r, on_delta);
                }
                if let Some(c) = delta.get("content").and_then(Value::as_str) {
                    self.emit_text(c, on_delta);
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let entry = self.tool_map.entry(idx).or_default();
                        if let Some(id) = tc.get("id").and_then(Value::as_str) {
                            entry.id = id.to_string();
                        }
                        if let Some(f) = tc.get("function") {
                            if let Some(name) = f.get("name").and_then(Value::as_str) {
                                entry.name.push_str(name);
                                self.events.push(json!({
                                    "type": "tool.started",
                                    "id": entry.id,
                                    "name": entry.name,
                                }));
                            }
                            if let Some(args) = f.get("arguments").and_then(Value::as_str) {
                                entry.args_buf.push_str(args);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Convenience helper parsing a complete SSE buffer via [`SseStreamState`].
#[cfg(test)]
pub fn parse_sse_stream(raw: &str, protocol: &str) -> Value {
    let mut state = SseStreamState::new(protocol);
    state.push_bytes(raw.as_bytes(), &mut |_| {});
    state.finish(&mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_skips_sub2api_placeholder_and_captures_failed_error() {
        let raw = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\" \",\"sub2api_placeholder\":true}\n\n",
            "event: response.failed\n",
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"quota exceeded\"}}}\n\n"
        );
        let parsed = parse_sse_stream(raw, "openai-responses");
        assert_eq!(parsed["text"], "");
        assert_eq!(parsed["upstreamError"], "quota exceeded");
        assert_eq!(parsed["streamCompleted"], false);
    }

    #[test]
    fn streaming_holdback_strips_chunked_xml_pseudo_tool_tag_without_leaking() {
        let mut state = SseStreamState::new("openai-chat-completions");
        let mut live_chunks = Vec::new();
        let frames = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"前缀 \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<user\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"__reply text=\\\"你好\\\"\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"></user__reply>\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" 后缀\"}}]}\n\n",
            "data: [DONE]\n\n",
        ];
        for f in frames {
            state.push_bytes(f.as_bytes(), &mut |ev| {
                if ev["kind"] == "text" {
                    if let Some(d) = ev["delta"].as_str() {
                        live_chunks.push(d.to_string());
                    }
                }
            });
        }
        let parsed = state.finish(&mut |ev| {
            if ev["kind"] == "text" {
                if let Some(d) = ev["delta"].as_str() {
                    live_chunks.push(d.to_string());
                }
            }
        });
        let emitted = live_chunks.join("");
        assert!(!emitted.contains("<user__reply"), "leaked raw tag: {emitted}");
        assert!(emitted.contains("前缀"));
        assert!(emitted.contains("后缀"));
        assert!(parsed["text"].as_str().unwrap_or("").contains("<user__reply"));
    }

    #[test]
    fn streaming_plain_chinese_emits_immediately_without_buffering() {
        let mut state = SseStreamState::new("openai-chat-completions");
        let mut live = Vec::new();
        state.push_bytes(
            "data: {\"choices\":[{\"delta\":{\"content\":\"普通中文文本直接输出\"}}]}\n\n".as_bytes(),
            &mut |ev| {
                if ev["kind"] == "text" {
                    live.push(ev["delta"].as_str().unwrap_or("").to_string());
                }
            },
        );
        assert_eq!(live, vec!["普通中文文本直接输出".to_string()]);
    }
}
