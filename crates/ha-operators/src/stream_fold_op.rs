//! Single-Source Declarative Stream Event Fold & AGY Subprocess Policy Tables.
//!
//! Centralizes:
//! 1. Anthropic Messages (`/v1/messages`) JSON & SSE event folding (`ANTHROPIC_SSE_EVENT_TABLE`,
//!    `ANTHROPIC_DELTA_KIND_TABLE`, `ANTHROPIC_CONTENT_BLOCK_TABLE`).
//! 2. OpenAI / Codex Responses (`/v1/responses`, `/codex/responses`) JSON & SSE event folding
//!    (`RESPONSES_SSE_EVENT_TABLE`, `RESPONSES_OUTPUT_ITEM_TABLE`).
//! 3. AGY CLI subprocess flags, session scope, prompt templates, tool-step extraction, quota
//!    table parsing, error retryability classification, and turn auto-close rules.

use crate::retry_op::RetryError;
use crate::tool_wire_op::decode_wire_tool_name;
use ha_types::{
    ConsoleAgentRole, ModelEvent, ModelUsage, SubagentRole, TaskSnapshot, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const AGY_READONLY_SETTINGS_JSON: &str =
    r#"{"permissions":{"allow":["read_file(*)"],"deny":["write_file(*)","command(*)"]}}"#;

fn parse_object_json_args(raw: &str, wrap_raw_on_non_object: bool) -> BTreeMap<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        _ if wrap_raw_on_non_object => {
            let mut m = BTreeMap::new();
            m.insert("raw".to_string(), Value::String(raw.to_string()));
            m
        }
        _ => BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// 1. Anthropic Messages API (`/v1/messages`) Stream & JSON Fold Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicContentBlockKind {
    Thinking,
    Text,
    ToolUse,
}

// @table:protocols object=AnthropicContentBlock module=stream_fold_op
pub const ANTHROPIC_CONTENT_BLOCK_TABLE: &[(&str, AnthropicContentBlockKind)] = &[
    ("thinking", AnthropicContentBlockKind::Thinking),
    ("text", AnthropicContentBlockKind::Text),
    ("tool_use", AnthropicContentBlockKind::ToolUse),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicSseEventKind {
    MessageStart,
    ContentBlockStart,
    ContentBlockDelta,
    ContentBlockStop,
    MessageDelta,
}

// @table:protocols object=AnthropicSseEvent module=stream_fold_op
pub const ANTHROPIC_SSE_EVENT_TABLE: &[(&str, AnthropicSseEventKind)] = &[
    ("message_start", AnthropicSseEventKind::MessageStart),
    ("content_block_start", AnthropicSseEventKind::ContentBlockStart),
    ("content_block_delta", AnthropicSseEventKind::ContentBlockDelta),
    ("content_block_stop", AnthropicSseEventKind::ContentBlockStop),
    ("message_delta", AnthropicSseEventKind::MessageDelta),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicDeltaKind {
    ThinkingDelta,
    TextDelta,
    InputJsonDelta,
}

// @table:protocols object=AnthropicDeltaKind module=stream_fold_op
pub const ANTHROPIC_DELTA_KIND_TABLE: &[(&str, AnthropicDeltaKind)] = &[
    ("thinking_delta", AnthropicDeltaKind::ThinkingDelta),
    ("text_delta", AnthropicDeltaKind::TextDelta),
    ("input_json_delta", AnthropicDeltaKind::InputJsonDelta),
];

pub fn parse_anthropic_usage(u: Option<&Value>) -> Option<ModelUsage> {
    let obj = u?.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = obj.get("output_tokens").and_then(|v| v.as_u64());
    let cached_input_tokens = obj.get("cache_read_input_tokens").and_then(|v| v.as_u64());
    if input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(ModelUsage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens: match (input_tokens, output_tokens) {
            (Some(i), Some(o)) => Some(i + o),
            _ => None,
        },
    })
}

pub fn fold_anthropic_json_response(
    data: &Value,
    wire_to_internal: &BTreeMap<String, String>,
) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    let mut full_text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = data.get("content").and_then(|v| v.as_array()) {
        for b in blocks {
            let Some(b_type) = b.get("type").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some((_, kind)) = ANTHROPIC_CONTENT_BLOCK_TABLE
                .iter()
                .find(|(k, _)| *k == b_type)
            else {
                continue;
            };
            match kind {
                AnthropicContentBlockKind::Thinking => {
                    if let Some(t) = b.get("thinking").and_then(|v| v.as_str()) {
                        if !t.is_empty() {
                            events.push(ModelEvent::ReasoningDelta {
                                delta: t.to_string(),
                            });
                        }
                    }
                }
                AnthropicContentBlockKind::Text => {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        full_text.push_str(t);
                        events.push(ModelEvent::TextDelta {
                            delta: t.to_string(),
                        });
                    }
                }
                AnthropicContentBlockKind::ToolUse => {
                    let raw_name = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let call = ToolCall {
                        call_id: b
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call")
                            .to_string(),
                        name: decode_wire_tool_name(raw_name, wire_to_internal, true),
                        arguments: b
                            .get("input")
                            .and_then(|v| v.as_object())
                            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                            .unwrap_or_default(),
                    };
                    tool_calls.push(call.clone());
                    events.push(ModelEvent::ToolCall { call });
                }
            }
        }
    }
    let usage = parse_anthropic_usage(data.get("usage"));
    events.push(ModelEvent::Completed {
        text: full_text,
        tool_calls,
        usage,
    });
    events
}

#[derive(Debug, Default)]
pub struct AnthropicStreamAccumulator {
    full_text: String,
    tool_calls: Vec<ToolCall>,
    emitted_first_token: bool,
    current_tool: Option<(String, String, String)>,
    usage: Option<ModelUsage>,
}

impl AnthropicStreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fold_sse_event(
        &mut self,
        evt: &Value,
        wire_to_internal: &BTreeMap<String, String>,
    ) -> Vec<ModelEvent> {
        let mut out = Vec::new();
        let Some(evt_type) = evt.get("type").and_then(|v| v.as_str()) else {
            return out;
        };
        let Some((_, kind)) = ANTHROPIC_SSE_EVENT_TABLE
            .iter()
            .find(|(k, _)| *k == evt_type)
        else {
            return out;
        };

        match kind {
            AnthropicSseEventKind::MessageStart => {
                if let Some(u) = evt.get("message").and_then(|m| m.get("usage")) {
                    self.usage = parse_anthropic_usage(Some(u));
                }
            }
            AnthropicSseEventKind::ContentBlockStart => {
                if let Some(cb) = evt.get("content_block") {
                    let cb_kind = cb.get("type").and_then(|v| v.as_str()).and_then(|t| {
                        ANTHROPIC_CONTENT_BLOCK_TABLE
                            .iter()
                            .find(|(k, _)| *k == t)
                            .map(|(_, k)| *k)
                    });
                    if !self.emitted_first_token && cb_kind.is_some() {
                        self.emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                    if cb_kind == Some(AnthropicContentBlockKind::ToolUse) {
                        let id = cb
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call")
                            .to_string();
                        let raw_name = cb.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let name = decode_wire_tool_name(raw_name, wire_to_internal, true);
                        self.current_tool = Some((id, name, String::new()));
                    }
                }
            }
            AnthropicSseEventKind::ContentBlockDelta => {
                if let Some(delta) = evt.get("delta") {
                    if !self.emitted_first_token {
                        self.emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                    let Some(d_type) = delta.get("type").and_then(|v| v.as_str()) else {
                        return out;
                    };
                    if let Some((_, d_kind)) =
                        ANTHROPIC_DELTA_KIND_TABLE.iter().find(|(k, _)| *k == d_type)
                    {
                        match d_kind {
                            AnthropicDeltaKind::ThinkingDelta => {
                                if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                                    if !t.is_empty() {
                                        out.push(ModelEvent::ReasoningDelta {
                                            delta: t.to_string(),
                                        });
                                    }
                                }
                            }
                            AnthropicDeltaKind::TextDelta => {
                                if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                    self.full_text.push_str(t);
                                    out.push(ModelEvent::TextDelta {
                                        delta: t.to_string(),
                                    });
                                }
                            }
                            AnthropicDeltaKind::InputJsonDelta => {
                                if let (Some(ct), Some(part)) = (
                                    self.current_tool.as_mut(),
                                    delta.get("partial_json").and_then(|v| v.as_str()),
                                ) {
                                    ct.2.push_str(part);
                                }
                            }
                        }
                    }
                }
            }
            AnthropicSseEventKind::ContentBlockStop => {
                if let Some((id, name, raw_args)) = self.current_tool.take() {
                    let call = ToolCall {
                        call_id: id,
                        name,
                        arguments: parse_object_json_args(&raw_args, false),
                    };
                    self.tool_calls.push(call.clone());
                    out.push(ModelEvent::ToolCall { call });
                }
            }
            AnthropicSseEventKind::MessageDelta => {
                if let Some(out_toks) = evt
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(|v| v.as_u64())
                {
                    let u = self.usage.get_or_insert(ModelUsage {
                        input_tokens: None,
                        output_tokens: None,
                        cached_input_tokens: None,
                        total_tokens: None,
                    });
                    u.output_tokens = Some(out_toks);
                }
            }
        }
        out
    }

    pub fn into_completed_event(self) -> ModelEvent {
        ModelEvent::Completed {
            text: self.full_text,
            tool_calls: self.tool_calls,
            usage: self.usage,
        }
    }
}

// ---------------------------------------------------------------------------
// 2. OpenAI / Codex Responses API (`/v1/responses`) Stream & JSON Fold Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsesOutputItemKind {
    Message,
    FunctionCall,
    Reasoning,
}

// @table:protocols object=ResponsesOutputItem module=stream_fold_op
pub const RESPONSES_OUTPUT_ITEM_TABLE: &[(&str, ResponsesOutputItemKind)] = &[
    ("message", ResponsesOutputItemKind::Message),
    ("function_call", ResponsesOutputItemKind::FunctionCall),
    ("reasoning", ResponsesOutputItemKind::Reasoning),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsesSseEventKind {
    OutputTextDelta,
    ReasoningTextDelta,
    OutputItemAdded,
    FunctionCallArgsDelta,
    FunctionCallArgsDone,
    OutputItemDone,
    ResponseCompleted,
    ResponseFailed,
}

// @table:protocols object=ResponsesSseEvent module=stream_fold_op
pub const RESPONSES_SSE_EVENT_TABLE: &[(&str, ResponsesSseEventKind)] = &[
    ("response.output_text.delta", ResponsesSseEventKind::OutputTextDelta),
    (
        "response.reasoning_summary_text.delta",
        ResponsesSseEventKind::ReasoningTextDelta,
    ),
    (
        "response.reasoning_text.delta",
        ResponsesSseEventKind::ReasoningTextDelta,
    ),
    (
        "response.reasoning.delta",
        ResponsesSseEventKind::ReasoningTextDelta,
    ),
    ("response.output_item.added", ResponsesSseEventKind::OutputItemAdded),
    (
        "response.function_call_arguments.delta",
        ResponsesSseEventKind::FunctionCallArgsDelta,
    ),
    (
        "response.function_call_arguments.done",
        ResponsesSseEventKind::FunctionCallArgsDone,
    ),
    ("response.output_item.done", ResponsesSseEventKind::OutputItemDone),
    ("response.completed", ResponsesSseEventKind::ResponseCompleted),
    ("response.done", ResponsesSseEventKind::ResponseCompleted),
    ("response.failed", ResponsesSseEventKind::ResponseFailed),
    ("error", ResponsesSseEventKind::ResponseFailed),
];

pub fn parse_responses_usage(u: Option<&Value>) -> Option<ModelUsage> {
    let obj = u?.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = obj.get("output_tokens").and_then(|v| v.as_u64());
    let total_tokens = obj.get("total_tokens").and_then(|v| v.as_u64());
    let cached_input_tokens = obj
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64());
    if input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(ModelUsage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens,
    })
}

pub fn fold_responses_json_response(
    json_body: &Value,
    wire_to_internal: &BTreeMap<String, String>,
) -> (Vec<ModelEvent>, &'static str, Option<ModelUsage>) {
    let mut events = Vec::new();
    let mut full_text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(outputs) = json_body.get("output").and_then(|v| v.as_array()) {
        for item in outputs {
            let Some(item_type) = item.get("type").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some((_, kind)) = RESPONSES_OUTPUT_ITEM_TABLE
                .iter()
                .find(|(k, _)| *k == item_type)
            else {
                continue;
            };
            match kind {
                ResponsesOutputItemKind::Message => {
                    if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                        for p in parts {
                            if p.get("type").and_then(|v| v.as_str()) == Some("output_text") {
                                if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                    full_text.push_str(t);
                                    events.push(ModelEvent::TextDelta {
                                        delta: t.to_string(),
                                    });
                                }
                            }
                        }
                    }
                }
                ResponsesOutputItemKind::FunctionCall => {
                    if let (Some(call_id), Some(name)) = (
                        item.get("call_id").and_then(|v| v.as_str()),
                        item.get("name").and_then(|v| v.as_str()),
                    ) {
                        let args_raw = item.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                        let decoded_name = decode_wire_tool_name(name, wire_to_internal, true);
                        let call = ToolCall {
                            call_id: call_id.to_string(),
                            name: decoded_name,
                            arguments: parse_object_json_args(args_raw, true),
                        };
                        tool_calls.push(call.clone());
                        events.push(ModelEvent::ToolCall { call });
                    }
                }
                ResponsesOutputItemKind::Reasoning => {}
            }
        }
    }
    let finish_reason = if tool_calls.is_empty() {
        "completed"
    } else {
        "tool_calls"
    };
    let usage = parse_responses_usage(json_body.get("usage"));
    events.push(ModelEvent::Completed {
        text: full_text,
        tool_calls,
        usage: usage.clone(),
    });
    (events, finish_reason, usage)
}

pub struct ResponsesStreamAccumulator {
    full_text: String,
    pending_args: BTreeMap<String, (String, String, String)>,
    emitted_call_ids: BTreeSet<String>,
    sse_tail: VecDeque<String>,
    tool_calls: Vec<ToolCall>,
    emitted_first_token: bool,
    emitted_reasoning_delta: bool,
    usage: Option<ModelUsage>,
}

impl Default for ResponsesStreamAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponsesStreamAccumulator {
    pub fn new() -> Self {
        Self {
            full_text: String::new(),
            pending_args: BTreeMap::new(),
            emitted_call_ids: BTreeSet::new(),
            sse_tail: VecDeque::with_capacity(20),
            tool_calls: Vec::new(),
            emitted_first_token: false,
            emitted_reasoning_delta: false,
            usage: None,
        }
    }

    pub fn usage(&self) -> Option<ModelUsage> {
        self.usage.clone()
    }

    pub fn fold_sse_raw_line(
        &mut self,
        raw: &str,
        wire_to_internal: &BTreeMap<String, String>,
    ) -> Result<Vec<ModelEvent>, String> {
        if raw.is_empty() || raw == "[DONE]" {
            return Ok(Vec::new());
        }
        if self.sse_tail.len() >= 20 {
            self.sse_tail.pop_front();
        }
        self.sse_tail.push_back(raw.chars().take(400).collect());
        let Ok(evt) = serde_json::from_str::<Value>(raw) else {
            return Ok(Vec::new());
        };
        let Some(evt_type) = evt.get("type").and_then(|v| v.as_str()) else {
            return Ok(Vec::new());
        };
        let Some((_, kind)) = RESPONSES_SSE_EVENT_TABLE
            .iter()
            .find(|(k, _)| *k == evt_type)
        else {
            return Ok(Vec::new());
        };

        let mut out = Vec::new();
        match kind {
            ResponsesSseEventKind::OutputTextDelta => {
                if let Some(delta) = evt.get("delta").and_then(|v| v.as_str()) {
                    if !self.emitted_first_token {
                        self.emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                    self.full_text.push_str(delta);
                    out.push(ModelEvent::TextDelta {
                        delta: delta.to_string(),
                    });
                }
            }
            ResponsesSseEventKind::ReasoningTextDelta => {
                if !self.emitted_first_token {
                    self.emitted_first_token = true;
                    out.push(ModelEvent::FirstToken);
                }
                if let Some(delta) = evt.get("delta").and_then(|v| v.as_str()) {
                    if !delta.is_empty() {
                        self.emitted_reasoning_delta = true;
                        out.push(ModelEvent::ReasoningDelta {
                            delta: delta.to_string(),
                        });
                    }
                }
            }
            ResponsesSseEventKind::OutputItemAdded => {
                if let Some(item) = evt.get("item") {
                    let item_kind = item.get("type").and_then(|v| v.as_str()).and_then(|t| {
                        RESPONSES_OUTPUT_ITEM_TABLE
                            .iter()
                            .find(|(k, _)| *k == t)
                            .map(|(_, k)| *k)
                    });
                    if !self.emitted_first_token && item_kind.is_some() {
                        self.emitted_first_token = true;
                        out.push(ModelEvent::FirstToken);
                    }
                    if item_kind == Some(ResponsesOutputItemKind::FunctionCall) {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str());
                        let item_id = item.get("id").and_then(|v| v.as_str());
                        let name = item.get("name").and_then(|v| v.as_str());
                        if let (Some(cid), Some(name)) = (call_id, name) {
                            let initial_args = item
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            self.pending_args.insert(
                                cid.to_string(),
                                (cid.to_string(), name.to_string(), initial_args.clone()),
                            );
                            if let Some(iid) = item_id {
                                if iid != cid {
                                    self.pending_args.insert(
                                        iid.to_string(),
                                        (cid.to_string(), name.to_string(), initial_args),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            ResponsesSseEventKind::FunctionCallArgsDelta => {
                if !self.emitted_first_token {
                    self.emitted_first_token = true;
                    out.push(ModelEvent::FirstToken);
                }
                let key = evt
                    .get("item_id")
                    .or_else(|| evt.get("call_id"))
                    .and_then(|v| v.as_str());
                if let (Some(k), Some(delta)) = (key, evt.get("delta").and_then(|v| v.as_str())) {
                    if let Some(entry) = self.pending_args.get_mut(k) {
                        entry.2.push_str(delta);
                    }
                }
            }
            ResponsesSseEventKind::FunctionCallArgsDone => {
                let key = evt
                    .get("item_id")
                    .or_else(|| evt.get("call_id"))
                    .and_then(|v| v.as_str());
                if let Some(k) = key {
                    let entry = self.pending_args.remove(k);
                    let call_id = evt
                        .get("call_id")
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string)
                        .or_else(|| entry.as_ref().map(|e| e.0.clone()))
                        .unwrap_or_else(|| k.to_string());
                    if self.emitted_call_ids.insert(call_id.clone()) {
                        let raw_name = evt
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string)
                            .or_else(|| entry.as_ref().map(|e| e.1.clone()))
                            .unwrap_or_else(|| "unknown".to_string());
                        let name = decode_wire_tool_name(&raw_name, wire_to_internal, true);
                        let args_raw = evt
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string)
                            .or_else(|| entry.map(|e| e.2))
                            .unwrap_or_else(|| "{}".to_string());
                        let call = ToolCall {
                            call_id,
                            name,
                            arguments: parse_object_json_args(&args_raw, true),
                        };
                        self.tool_calls.push(call.clone());
                        out.push(ModelEvent::ToolCall { call });
                    }
                }
            }
            ResponsesSseEventKind::OutputItemDone => {
                if let Some(item) = evt.get("item") {
                    let item_kind = item.get("type").and_then(|v| v.as_str()).and_then(|t| {
                        RESPONSES_OUTPUT_ITEM_TABLE
                            .iter()
                            .find(|(k, _)| *k == t)
                            .map(|(_, k)| *k)
                    });
                    match item_kind {
                        Some(ResponsesOutputItemKind::FunctionCall) => {
                            let call_id = item
                                .get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(|v| v.as_str())
                                .map(ToString::to_string);
                            if let Some(cid) = call_id {
                                if self.emitted_call_ids.insert(cid.clone()) {
                                    let raw_name = item
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown");
                                    let name =
                                        decode_wire_tool_name(raw_name, wire_to_internal, true);
                                    let args_raw = item
                                        .get("arguments")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("{}");
                                    let call = ToolCall {
                                        call_id: cid,
                                        name,
                                        arguments: parse_object_json_args(args_raw, true),
                                    };
                                    self.tool_calls.push(call.clone());
                                    out.push(ModelEvent::ToolCall { call });
                                }
                            }
                        }
                        Some(ResponsesOutputItemKind::Message) if self.full_text.is_empty() => {
                            if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                                for p in parts {
                                    if p.get("type").and_then(|v| v.as_str()) == Some("output_text")
                                    {
                                        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                            self.full_text.push_str(t);
                                            out.push(ModelEvent::TextDelta {
                                                delta: t.to_string(),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        Some(ResponsesOutputItemKind::Reasoning) => {
                            if !self.emitted_reasoning_delta {
                                if let Some(summary) =
                                    item.get("summary").and_then(|v| v.as_array())
                                {
                                    for s in summary {
                                        if let Some(t) = s.get("text").and_then(|v| v.as_str()) {
                                            if !t.is_empty() {
                                                out.push(ModelEvent::ReasoningDelta {
                                                    delta: t.to_string(),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            ResponsesSseEventKind::ResponseCompleted => {
                if let Some(resp_obj) = evt.get("response") {
                    self.usage = parse_responses_usage(resp_obj.get("usage"));
                }
            }
            ResponsesSseEventKind::ResponseFailed => {
                let msg = evt
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        evt.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(|v| v.as_str())
                    })
                    .or_else(|| evt.get("message").and_then(|v| v.as_str()))
                    .unwrap_or("Responses stream failed");
                let tail_note = if self.sse_tail.is_empty() {
                    String::new()
                } else {
                    let tail_joined = self
                        .sse_tail
                        .iter()
                        .rev()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" | ");
                    format!(" [sse_tail: {tail_joined}]")
                };
                return Err(format!("{msg}{tail_note}"));
            }
        }
        Ok(out)
    }

    pub fn into_completed_event(self) -> (ModelEvent, Option<ModelUsage>, &'static str) {
        let finish_reason = if self.tool_calls.is_empty() {
            "completed"
        } else {
            "tool_calls"
        };
        let usage_clone = self.usage.clone();
        (
            ModelEvent::Completed {
                text: self.full_text,
                tool_calls: self.tool_calls,
                usage: self.usage,
            },
            usage_clone,
            finish_reason,
        )
    }
}

// ---------------------------------------------------------------------------
// 3. AGY CLI Subprocess Policy, CLI Args, Prompt, Tool Step & Quota Tables
// ---------------------------------------------------------------------------

// @table:operators object=AgyEmbeddedEffortSuffix module=stream_fold_op
pub const AGY_EMBEDDED_EFFORT_SUFFIX_TABLE: &[&str] =
    &["-minimal", "-low", "-medium", "-high", "-max"];

pub fn agy_model_has_embedded_effort(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    AGY_EMBEDDED_EFFORT_SUFFIX_TABLE
        .iter()
        .any(|suf| m.ends_with(suf))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgySessionScopeRule {
    pub is_design_agent: Option<bool>,
    pub has_parent_task: Option<bool>,
    pub has_subagent_role: Option<bool>,
    pub is_user_facing_role: Option<bool>,
    pub use_agent_scope: bool,
}

// @table:decisions object=AgySessionScopeRule module=stream_fold_op
pub const AGY_SESSION_SCOPE_TABLE: &[AgySessionScopeRule] = &[
    AgySessionScopeRule {
        is_design_agent: Some(true),
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: true,
    },
    AgySessionScopeRule {
        is_design_agent: Some(false),
        has_parent_task: Some(false),
        has_subagent_role: Some(false),
        is_user_facing_role: Some(true),
        use_agent_scope: true,
    },
    AgySessionScopeRule {
        is_design_agent: None,
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: false,
    },
];

pub fn should_use_agent_agy_session_scope(
    is_design_agent: bool,
    has_parent_task: bool,
    has_subagent_role: bool,
    role: ConsoleAgentRole,
) -> bool {
    let is_user_facing = matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit);
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    AGY_SESSION_SCOPE_TABLE
        .iter()
        .find(|r| {
            m(r.is_design_agent, is_design_agent)
                && m(r.has_parent_task, has_parent_task)
                && m(r.has_subagent_role, has_subagent_role)
                && m(r.is_user_facing_role, is_user_facing)
        })
        .is_some_and(|r| r.use_agent_scope)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyPermissionFlagRule {
    pub is_readonly_role: Option<bool>,
    pub is_turbo: Option<bool>,
    pub flags: &'static [&'static str],
}

// @table:decisions object=AgyPermissionFlagRule module=stream_fold_op
pub const AGY_PERMISSION_FLAG_TABLE: &[AgyPermissionFlagRule] = &[
    AgyPermissionFlagRule {
        is_readonly_role: Some(true),
        is_turbo: None,
        flags: &["--settings", AGY_READONLY_SETTINGS_JSON],
    },
    AgyPermissionFlagRule {
        is_readonly_role: Some(false),
        is_turbo: Some(true),
        flags: &["--mode", "auto", "--dangerously-skip-permissions"],
    },
    AgyPermissionFlagRule {
        is_readonly_role: Some(false),
        is_turbo: Some(false),
        flags: &["--mode", "accept-edits"],
    },
];

pub fn build_agy_probe_args(model: &str, effort: Option<&str>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    args.extend(
        [
            "--settings",
            AGY_READONLY_SETTINGS_JSON,
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "30s",
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

pub fn build_agy_turn_args(
    model: &str,
    effort: Option<&str>,
    is_readonly_role: bool,
    is_turbo: bool,
    prompt_mode: &str,
    resume_conversation_id: Option<&str>,
) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    if let Some(cid) = resume_conversation_id.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--conversation".to_string());
        args.push(cid.to_string());
    }
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    if let Some(rule) = AGY_PERMISSION_FLAG_TABLE
        .iter()
        .find(|r| m(r.is_readonly_role, is_readonly_role) && m(r.is_turbo, is_turbo))
    {
        args.extend(rule.flags.iter().map(|f| (*f).to_string()));
    }
    if prompt_mode != "native" {
        args.push("--disable-slash-commands".to_string());
    }
    args.extend(
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "0",
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyPromptTemplateKind {
    HumanAgentFullSystem,
    NativePlanner,
    NativeReviewer,
    NativeAuditor,
    NativeWorker,
    NativeReadonlyGeneric,
    NativeOrchestratorWithKernelBridge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyPromptTemplateRule {
    pub is_native_mode: Option<bool>,
    pub subagent_role: Option<Option<SubagentRole>>,
    pub is_readonly_role: Option<bool>,
    pub template: AgyPromptTemplateKind,
}

// @table:protocols object=AgyPromptTemplate module=stream_fold_op
pub const AGY_PROMPT_TEMPLATE_TABLE: &[AgyPromptTemplateRule] = &[
    AgyPromptTemplateRule {
        is_native_mode: Some(false),
        subagent_role: None,
        is_readonly_role: None,
        template: AgyPromptTemplateKind::HumanAgentFullSystem,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Planner)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativePlanner,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Reviewer)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeReviewer,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Auditor)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeAuditor,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Worker)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeWorker,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(true),
        template: AgyPromptTemplateKind::NativeReadonlyGeneric,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(false),
        template: AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge,
    },
];

#[allow(clippy::too_many_arguments)]
pub fn build_agy_prompt_payload(
    prompt_mode: &str,
    subagent_role: Option<SubagentRole>,
    is_readonly_role: bool,
    task_id: &str,
    holder: &str,
    cwd_display: &str,
    port: u16,
    system_prompt: &str,
    user_context_prompt: &str,
) -> String {
    let is_native = prompt_mode == "native";
    let kind = AGY_PROMPT_TEMPLATE_TABLE
        .iter()
        .find(|r| {
            r.is_native_mode.map_or(true, |v| v == is_native)
                && r.subagent_role.map_or(true, |v| v == subagent_role)
                && r.is_readonly_role.map_or(true, |v| v == is_readonly_role)
        })
        .map(|r| r.template)
        .unwrap_or(AgyPromptTemplateKind::HumanAgentFullSystem);

    match kind {
        AgyPromptTemplateKind::HumanAgentFullSystem => format!(
            "[HumanAgent 角色系统提示词与执行合同]\n{system_prompt}\n\n[HumanAgent 压缩上下文与任务指令]\n{user_context_prompt}\n\n[交付要求]\n请严格遵守上述角色边界与写域约束，完成后输出清晰的 Markdown 总结（包含：目标、过程、结果、下一步建议）。"
        ),
        AgyPromptTemplateKind::NativePlanner => format!(
            "[HumanAgent Planner 角色交付合同]\n你正在作为 HumanAgent 的只读规划子代理（Planner）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、配置与文档，严禁修改文件或执行命令。\n- 单轮直出：不要反问用户，直接输出可执行的结构化 Markdown 方案（包含：目标与范围、改动文件与写域划分、执行步骤、验收标准与风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeReviewer => format!(
            "[HumanAgent Reviewer 角色交付合同]\n你正在作为 HumanAgent 的独立只读审查子代理（Reviewer）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读代码与变更证据，严禁修改文件或执行命令。\n- 单轮直出：不要反问用户，直接给出明确的 Markdown 审查结论（包含：结论[通过/驳回]、逐项问题与源码位置、缺失验收与修复建议）。\n\n审查目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeAuditor => format!(
            "[HumanAgent 深度审计 Auditor 角色交付合同]\n你正在作为 HumanAgent 的独立只读深度审计子代理（Auditor）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、git diff/log、配置与只读测试输出，严禁修改任何生产代码。\n- 必查四项：1) 架构符合度（唯一 owner、分层收口、骨架+算子+配置）；2) 硬编码/补丁/绕过/静默吞错排查；3) 真实完成度核验（对照原始任务描述与真实证据）；4) 潜在边界/并发/安全/回归风险。\n- 单轮直出：不要反问用户，直接输出结构化 Markdown 深度审计报告（包含最终结论[通过/有风险/需返工]、文件:行号证据与最小修复建议）。\n\n审计目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeWorker => format!(
            "[HumanAgent Worker 角色交付合同]\n你正在作为 HumanAgent 的执行子代理（Worker）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 专注交付：在分配的工作目录与写域内完成实现和验证；不要越权创建跨项目工单或外部任务。\n- 单轮直出：不要反问用户（确遇外部阻塞时直接说明卡点与已试路径），完成后输出清晰的 Markdown 交付总结（包含：目标、改动文件、验证命令与结果、剩余风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeReadonlyGeneric => format!(
            "[HumanAgent 只读角色交付合同]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：严禁修改文件或执行命令。\n- 单轮直出：完成后直接输出清晰的 Markdown 总结（包含目标、依据、结论与下一步建议）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge => format!(
            "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`scope.status`、`task.create`、`ticket.create`、`checkpoint.read`、`board.read`、`ask.agent`、`memory.propose_approval`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n任务目标与上下文：\n{user_context_prompt}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。"
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyJsonlEventKind {
    Init,
    StepUpdate,
    Result,
}

// @table:protocols object=AgyJsonlEvent module=stream_fold_op
pub const AGY_JSONL_EVENT_TABLE: &[(&str, AgyJsonlEventKind)] = &[
    ("init", AgyJsonlEventKind::Init),
    ("step_update", AgyJsonlEventKind::StepUpdate),
    ("result", AgyJsonlEventKind::Result),
];

pub fn classify_agy_jsonl_event(v: &Value) -> Option<AgyJsonlEventKind> {
    let ev = v.get("event")?.as_str()?;
    AGY_JSONL_EVENT_TABLE
        .iter()
        .find(|(k, _)| *k == ev)
        .map(|(_, kind)| *kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyToolStepState {
    Active,
    Done,
    Error,
}

#[derive(Debug, Clone)]
pub struct AgyToolStepEvent {
    pub call_id: String,
    pub tool_name: String,
    pub state: AgyToolStepState,
    pub parameters: Value,
    pub duration_ms: u64,
    pub error_message: Option<String>,
    pub file_change_path: Option<String>,
}

// @table:protocols object=AgyToolStepStateMap module=stream_fold_op
pub const AGY_TOOL_STEP_STATE_TABLE: &[(&str, AgyToolStepState)] = &[
    ("ACTIVE", AgyToolStepState::Active),
    ("DONE", AgyToolStepState::Done),
    ("ERROR", AgyToolStepState::Error),
];

// @table:operators object=AgyWriteToolName module=stream_fold_op
pub const AGY_WRITE_TOOL_NAME_TABLE: &[&str] = &[
    "write_file",
    "write_to_file",
    "edit_file",
    "replace_file_content",
    "multi_replace_file_content",
    "sed_file",
    "notebook_edit",
];

// @table:operators object=AgyFilePathParamKey module=stream_fold_op
pub const AGY_FILE_PATH_PARAM_KEY_TABLE: &[&str] =
    &["Path", "path", "TargetFile", "target_file", "file_path"];

pub fn extract_agy_tool_step_event(su: &Value) -> Option<AgyToolStepEvent> {
    if su.get("step_type").and_then(|v| v.as_str()) != Some("tool") {
        return None;
    }
    let state_raw = su.get("state").and_then(|v| v.as_str())?;
    let state = AGY_TOOL_STEP_STATE_TABLE
        .iter()
        .find(|(k, _)| *k == state_raw)
        .map(|(_, s)| *s)?;
    let step_index = su.get("step_index").and_then(|v| v.as_u64()).unwrap_or(0);
    let tool_info = su.get("tool_info");
    let tool_name = su
        .get("tool_name")
        .and_then(|v| v.as_str())
        .or_else(|| {
            tool_info
                .and_then(|ti| ti.get("name"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("unknown_tool")
        .trim()
        .to_string();
    let parameters = tool_info
        .and_then(|ti| ti.get("parameters"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let duration_ms = su
        .get("duration_seconds")
        .and_then(|v| v.as_f64())
        .map(|s| (s.max(0.0) * 1000.0).round() as u64)
        .unwrap_or(0);
    let error_message = tool_info
        .and_then(|ti| ti.get("error"))
        .and_then(|err| {
            err.get("message")
                .and_then(|v| v.as_str())
                .or_else(|| err.as_str())
        })
        .map(ToString::to_string);

    let is_write_tool = AGY_WRITE_TOOL_NAME_TABLE.contains(&tool_name.as_str());
    let file_change_path = if state == AgyToolStepState::Done && is_write_tool {
        AGY_FILE_PATH_PARAM_KEY_TABLE
            .iter()
            .find_map(|k| parameters.get(*k).and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };

    Some(AgyToolStepEvent {
        call_id: format!("agy-step-{step_index}"),
        tool_name,
        state,
        parameters,
        duration_ms,
        error_message,
        file_change_path,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyErrorMarkerRow {
    pub pattern: &'static str,
    pub case_insensitive_ascii: bool,
}

// @table:decisions object=AgyErrorMarker module=stream_fold_op
pub const AGY_NON_RETRYABLE_ERROR_MARKER_TABLE: &[AgyErrorMarkerRow] = &[
    AgyErrorMarkerRow {
        pattern: "未找到本机 agy CLI",
        case_insensitive_ascii: false,
    },
    AgyErrorMarkerRow {
        pattern: "AGY init.model 不一致",
        case_insensitive_ascii: false,
    },
    AgyErrorMarkerRow {
        pattern: "AGY 任务已被中止",
        case_insensitive_ascii: false,
    },
    AgyErrorMarkerRow {
        pattern: "invalid value",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "flag provided but not defined",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "unknown model",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "invalid_api_key",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "unauthorized",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "authentication failed",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "not logged in",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "status 401",
        case_insensitive_ascii: true,
    },
    AgyErrorMarkerRow {
        pattern: "status 403",
        case_insensitive_ascii: true,
    },
];

pub fn classify_agy_error_message(msg: &str, aborted: bool) -> RetryError {
    if aborted {
        return RetryError {
            code: "task.aborted".into(),
            message: "AGY 任务已被中止".into(),
            retryable: false,
        };
    }
    let lower = msg.to_ascii_lowercase();
    let non_retryable = AGY_NON_RETRYABLE_ERROR_MARKER_TABLE.iter().any(|row| {
        if row.case_insensitive_ascii {
            lower.contains(row.pattern)
        } else {
            msg.contains(row.pattern)
        }
    });
    RetryError {
        code: if non_retryable {
            "agy.non_retryable".into()
        } else {
            "agy.transient".into()
        },
        message: msg.to_string(),
        retryable: !non_retryable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyAutoCloseRule {
    pub is_terminal_status: Option<bool>,
    pub is_parked_status: Option<bool>,
    pub owner_changed_from_holder: Option<bool>,
    pub has_live_children: Option<bool>,
    pub should_auto_close: bool,
}

// @table:decisions object=AgyAutoCloseRule module=stream_fold_op
pub const AGY_AUTO_CLOSE_DECISION_TABLE: &[AgyAutoCloseRule] = &[
    AgyAutoCloseRule {
        is_terminal_status: Some(true),
        is_parked_status: None,
        owner_changed_from_holder: None,
        has_live_children: None,
        should_auto_close: false,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(true),
        owner_changed_from_holder: None,
        has_live_children: None,
        should_auto_close: false,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(true),
        has_live_children: None,
        should_auto_close: false,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(false),
        has_live_children: Some(true),
        should_auto_close: false,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(false),
        has_live_children: Some(false),
        should_auto_close: true,
    },
];

pub fn should_auto_close_after_agy_turn(
    latest_snap: &TaskSnapshot,
    holder: &str,
    has_live_children: bool,
) -> bool {
    let is_terminal = latest_snap.status.is_terminal();
    let is_parked = matches!(
        latest_snap.status,
        TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
    );
    let owner_changed = latest_snap
        .current_owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|owner| owner != holder);
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    AGY_AUTO_CLOSE_DECISION_TABLE
        .iter()
        .find(|r| {
            m(r.is_terminal_status, is_terminal)
                && m(r.is_parked_status, is_parked)
                && m(r.owner_changed_from_holder, owner_changed)
                && m(r.has_live_children, has_live_children)
        })
        .is_some_and(|r| r.should_auto_close)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyQuotaFamilySpecRow {
    pub id: &'static str,
    pub family_label: &'static str,
    pub plan_type_label: &'static str,
    pub line_tokens: &'static [&'static str],
    pub model_tokens: &'static [&'static str],
}

// @table:protocols object=AgyQuotaFamilySpec module=stream_fold_op
pub const AGY_QUOTA_FAMILY_SPEC_TABLE: &[AgyQuotaFamilySpecRow] = &[
    AgyQuotaFamilySpecRow {
        id: "gemini",
        family_label: "Gemini Models",
        plan_type_label: "AGY · Gemini",
        line_tokens: &["gemini"],
        model_tokens: &["gemini"],
    },
    AgyQuotaFamilySpecRow {
        id: "claude_gpt",
        family_label: "Claude and GPT models",
        plan_type_label: "AGY · Claude/GPT",
        line_tokens: &["claude", "gpt"],
        model_tokens: &["claude", "gpt", "opus", "sonnet"],
    },
];

pub fn parse_agy_usage_output(raw: &str, model: Option<&str>) -> Value {
    #[derive(Default, Clone)]
    struct BucketState {
        five_h_rem: Option<f64>,
        weekly_rem: Option<f64>,
        five_h_reset: Option<String>,
        weekly_reset: Option<String>,
    }

    let mut buckets: Vec<BucketState> = vec![BucketState::default(); AGY_QUOTA_FAMILY_SPEC_TABLE.len()];

    for raw_line in raw.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() || !line.contains('%') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let Some(fam_idx) = AGY_QUOTA_FAMILY_SPEC_TABLE
            .iter()
            .position(|spec| spec.line_tokens.iter().any(|tok| lower.contains(tok)))
        else {
            continue;
        };
        let is_weekly = lower.contains("weekly");
        let is_5h =
            lower.contains("five hour") || lower.contains("5 hour") || lower.contains("5h");
        if !is_weekly && !is_5h {
            continue;
        }
        let Some(pct_idx) = line.find('%') else {
            continue;
        };
        let before = line[..pct_idx].trim_end();
        let num_str: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let Ok(rem_pct) = num_str.parse::<f64>() else {
            continue;
        };
        let rem_clamped = rem_pct.clamp(0.0, 100.0);
        let reset_text = line[pct_idx + 1..].trim();
        let reset_opt = if reset_text.is_empty()
            || reset_text.starts_with("1969-")
            || reset_text.starts_with("1970-")
        {
            None
        } else {
            Some(reset_text.to_string())
        };
        if is_weekly {
            buckets[fam_idx].weekly_rem = Some(rem_clamped);
            buckets[fam_idx].weekly_reset = reset_opt;
        } else if is_5h {
            buckets[fam_idx].five_h_rem = Some(rem_clamped);
            buckets[fam_idx].five_h_reset = reset_opt;
        }
    }

    let preferred_idx = model
        .and_then(|m| {
            let l = m.to_ascii_lowercase();
            AGY_QUOTA_FAMILY_SPEC_TABLE
                .iter()
                .enumerate()
                .find(|(_, spec)| spec.model_tokens.iter().any(|tok| l.contains(tok)))
                .map(|(idx, _)| idx)
        })
        .filter(|&idx| buckets[idx].five_h_rem.is_some() || buckets[idx].weekly_rem.is_some())
        .unwrap_or(0);

    let chosen_spec = &AGY_QUOTA_FAMILY_SPEC_TABLE[preferred_idx];
    let chosen = &buckets[preferred_idx];

    let primary_window = chosen.five_h_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 18_000,
            "resetAtText": chosen.five_h_reset,
        })
    });
    let secondary_window = chosen.weekly_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 604_800,
            "resetAtText": chosen.weekly_reset,
        })
    });
    let limit_reached = chosen.five_h_rem.is_some_and(|r| r <= 0.0)
        || chosen.weekly_rem.is_some_and(|r| r <= 0.0);

    let mut agy_buckets = Vec::new();
    for (spec, b) in AGY_QUOTA_FAMILY_SPEC_TABLE.iter().zip(buckets.iter()) {
        if b.five_h_rem.is_some() || b.weekly_rem.is_some() {
            agy_buckets.push(json!({
                "family": spec.family_label,
                "fiveHourRemainingPercent": b.five_h_rem,
                "weeklyRemainingPercent": b.weekly_rem,
                "fiveHourResetAt": b.five_h_reset,
                "weeklyResetAt": b.weekly_reset,
            }));
        }
    }

    json!({
        "ok": true,
        "supported": primary_window.is_some() || secondary_window.is_some(),
        "planType": chosen_spec.plan_type_label,
        "limitReached": limit_reached,
        "primaryWindow": primary_window,
        "secondaryWindow": secondary_window,
        "agyBuckets": agy_buckets,
    })
}

pub fn parse_agy_endpoint_marker(base_url: &str) -> Option<(String, Option<String>)> {
    let rest = base_url.strip_prefix("agy://")?;
    let (mode_raw, qs) = rest.split_once('?').unwrap_or((rest, ""));
    let prompt_mode = if mode_raw.eq_ignore_ascii_case("native") {
        "native".to_string()
    } else {
        "humanagent".to_string()
    };
    let effort = qs.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == "effort" && !v.trim().is_empty() {
            Some(v.trim().to_string())
        } else {
            None
        }
    });
    Some((prompt_mode, effort))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_and_responses_accumulators_fold_sse_events_via_tables() {
        let wire_map = BTreeMap::new();
        let mut ant = AnthropicStreamAccumulator::new();
        let e1 = ant.fold_sse_event(
            &json!({"type":"content_block_start","content_block":{"type":"tool_use","id":"tu1","name":"code.search"}}),
            &wire_map,
        );
        assert!(e1.iter().any(|e| matches!(e, ModelEvent::FirstToken)));
        let _ = ant.fold_sse_event(
            &json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"q\":\"ok\"}"}}),
            &wire_map,
        );
        let e3 = ant.fold_sse_event(&json!({"type":"content_block_stop"}), &wire_map);
        assert!(e3
            .iter()
            .any(|e| matches!(e, ModelEvent::ToolCall { call } if call.name == "code.search")));
        assert!(matches!(ant.into_completed_event(), ModelEvent::Completed { .. }));

        let mut resp = ResponsesStreamAccumulator::new();
        let r1 = resp
            .fold_sse_raw_line(
                r#"{"type":"response.output_text.delta","delta":"hello "}"#,
                &wire_map,
            )
            .unwrap();
        assert!(r1.iter().any(|e| matches!(e, ModelEvent::FirstToken)));
        let err = resp
            .fold_sse_raw_line(
                r#"{"type":"response.failed","response":{"error":{"message":"quota exceeded"}}}"#,
                &wire_map,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded") && err.contains("[sse_tail:"));
    }

    #[test]
    fn agy_permission_and_prompt_tables_cover_all_combinations() {
        for ro in [false, true] {
            for turbo in [false, true] {
                let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                assert!(AGY_PERMISSION_FLAG_TABLE
                    .iter()
                    .any(|r| m(r.is_readonly_role, ro) && m(r.is_turbo, turbo)));
            }
        }
        for native in [false, true] {
            for sr in [
                None,
                Some(SubagentRole::Planner),
                Some(SubagentRole::Reviewer),
                Some(SubagentRole::Auditor),
                Some(SubagentRole::Worker),
            ] {
                for ro in [false, true] {
                    assert!(AGY_PROMPT_TEMPLATE_TABLE.iter().any(|r| {
                        r.is_native_mode.map_or(true, |v| v == native)
                            && r.subagent_role.map_or(true, |v| v == sr)
                            && r.is_readonly_role.map_or(true, |v| v == ro)
                    }));
                }
            }
        }
    }
}
