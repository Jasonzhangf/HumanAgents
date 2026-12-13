//! Single-Source Declarative Stream Event Fold & AGY Subprocess Policy Tables.
//!
//! Centralizes:
//! 1. Anthropic Messages (`/v1/messages`) JSON & SSE event folding (`ANTHROPIC_SSE_EVENT_TABLE`,
//!    `ANTHROPIC_DELTA_KIND_TABLE`, `ANTHROPIC_CONTENT_BLOCK_TABLE`).
//! 2. OpenAI / Codex Responses (`/v1/responses`, `/codex/responses`) JSON & SSE event folding
//!    (`RESPONSES_SSE_EVENT_TABLE`, `RESPONSES_OUTPUT_ITEM_TABLE`).
//! 3. AGY CLI subprocess flags, session scope, prompt templates, tool-step extraction, quota
//!    table parsing, error retryability classification, and turn auto-close rules.

use crate::fsm::{table_evaluate_transition, TransitionRule};
use crate::retry_op::RetryError;
use crate::tool_wire_op::decode_wire_tool_name;
use ha_types::{
    ConsoleAgentRole, ModelEvent, ModelUsage, SubagentRole, TaskSnapshot, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};

pub const AGY_READONLY_SETTINGS_JSON: &str =
    r#"{"permissions":{"allow":["read_file(*)"],"deny":["write_file(*)","command(*)"]}}"#;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Reading,
    TerminalReceived,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Data,
    Complete,
    Eof,
}

// @table:transitions object=HttpModelStream module=stream_fold_op
const TRANSITIONS: &[TransitionRule<Phase, Frame>] = &[
    TransitionRule::new(Phase::Reading, Frame::Data, Phase::Reading),
    TransitionRule::new(Phase::Reading, Frame::Complete, Phase::TerminalReceived),
    TransitionRule::new(Phase::TerminalReceived, Frame::Eof, Phase::Done),
];

#[derive(Clone, Copy)]
enum Terminal {
    Success,
    ToolUse,
    Incomplete,
    Failed,
}

// @table:protocols object=ResponsesStatus module=stream_fold_op protocol=responses_status dir=in
const RESPONSES_STATUS_TABLE: &[(&str, Terminal)] = &[
    ("completed", Terminal::Success),
    ("incomplete", Terminal::Incomplete),
    ("in_progress", Terminal::Incomplete),
    ("queued", Terminal::Incomplete),
    ("failed", Terminal::Failed),
    ("cancelled", Terminal::Failed),
];

// @table:protocols object=AnthropicStopReason module=stream_fold_op protocol=anthropic_stop dir=in
const ANTHROPIC_STOP_TABLE: &[(&str, Terminal)] = &[
    ("end_turn", Terminal::Success),
    ("stop_sequence", Terminal::Success),
    ("tool_use", Terminal::ToolUse),
    ("max_tokens", Terminal::Incomplete),
    ("model_context_window_exceeded", Terminal::Incomplete),
    ("pause_turn", Terminal::Incomplete),
    ("refusal", Terminal::Failed),
];

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

pub(crate) fn invalid(message: impl Into<String>) -> RetryError {
    RetryError {
        code: "provider.parse".into(),
        message: message.into(),
        retryable: false,
    }
}

fn incomplete(message: &str) -> RetryError {
    RetryError {
        code: "provider.incomplete".into(),
        message: message.into(),
        retryable: true,
    }
}

fn provider_failure(data: &Value) -> RetryError {
    let error = data.pointer("/response/error").unwrap_or(&data["error"]);
    let message = error["message"]
        .as_str()
        .or_else(|| data["message"].as_str())
        .or_else(|| data["status"].as_str())
        .or_else(|| data["stop_reason"].as_str())
        .unwrap_or("provider reported failure");
    const TRANSIENT: &[&str] = &[
        "overloaded_error",
        "rate_limit_error",
        "api_error",
        "server_error",
        "rate_limit_exceeded",
    ];
    let kind = error["type"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .or_else(|| data["code"].as_str());
    RetryError {
        code: "provider.stream_error".into(),
        message: message.into(),
        retryable: kind.is_some_and(|k| TRANSIENT.contains(&k)),
    }
}

fn validate_terminal(
    data: &Value,
    field: &str,
    table: &[(&str, Terminal)],
    optional: bool,
) -> Result<Terminal, RetryError> {
    if !data.is_object() {
        return Err(invalid("expected terminal object"));
    }
    if !data["error"].is_null() || data["type"] == "error" {
        return Err(provider_failure(data));
    }
    // SSE carries a separate explicit completion event. JSON has no such signal.
    if optional && data.get(field).is_none() {
        return Ok(Terminal::Success);
    }
    let value = identity(data, field)?;
    match lookup(table, value) {
        Some(t @ (Terminal::Success | Terminal::ToolUse)) => Ok(t),
        Some(Terminal::Incomplete) => Err(incomplete(value)),
        Some(Terminal::Failed) => Err(provider_failure(data)),
        None => Err(invalid(format!("unknown {field}: {value}"))),
    }
}

fn array<'a>(obj: &'a Value, key: &str) -> Result<&'a Vec<Value>, RetryError> {
    obj[key]
        .as_array()
        .ok_or_else(|| invalid(format!("expected array: {key}")))
}

fn string<'a>(obj: &'a Value, key: &str) -> Result<&'a str, RetryError> {
    obj[key]
        .as_str()
        .ok_or_else(|| invalid(format!("expected string: {key}")))
}

fn identity<'a>(obj: &'a Value, key: &str) -> Result<&'a str, RetryError> {
    let value = string(obj, key)?;
    if value.trim().is_empty() {
        return Err(invalid(format!("empty {key}")));
    }
    Ok(value)
}

fn optional_id<'a>(obj: &'a Value, key: &str) -> Result<Option<&'a str>, RetryError> {
    obj.get(key).map(|_| identity(obj, key)).transpose()
}

fn parse_object_json_args(raw: &str) -> Result<BTreeMap<String, Value>, RetryError> {
    serde_json::from_str(raw).map_err(|e| invalid(format!("invalid tool arguments: {e}")))
}

#[derive(Default)]
struct StreamOutput {
    phase: Phase,
    text: String,
    calls: Vec<ToolCall>,
    usage: Option<ModelUsage>,
    first: bool,
}

impl StreamOutput {
    fn advance(&mut self, frame: Frame) -> Result<(), RetryError> {
        self.phase = table_evaluate_transition(self.phase, frame, TRANSITIONS, |_, _| {
            "unexpected event after stream completion"
        })
        .map_err(|msg| match frame {
            Frame::Eof => incomplete("EOF before completion event"),
            _ => invalid(msg),
        })?;
        Ok(())
    }

    fn first_token(&mut self, out: &mut Vec<ModelEvent>) {
        if !self.first {
            self.first = true;
            out.insert(0, ModelEvent::FirstToken);
        }
    }

    fn push_text(&mut self, delta: &str, out: &mut Vec<ModelEvent>) {
        self.text.push_str(delta);
        out.push(ModelEvent::TextDelta {
            delta: delta.into(),
        });
    }

    fn push_call(&mut self, call: ToolCall, out: &mut Vec<ModelEvent>) -> Result<(), RetryError> {
        if let Some(prev) = self.calls.iter().find(|c| c.call_id == call.call_id) {
            return if prev == &call {
                Ok(())
            } else {
                Err(invalid("conflicting tool calls"))
            };
        }
        self.calls.push(call.clone());
        out.push(ModelEvent::ToolCall { call });
        Ok(())
    }

    fn finish(mut self) -> Result<ModelEvent, RetryError> {
        self.advance(Frame::Eof)?;
        Ok(ModelEvent::Completed {
            text: self.text,
            tool_calls: self.calls,
            usage: self.usage,
        })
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

// @table:protocols object=AnthropicContentBlock module=stream_fold_op protocol=anthropic_content dir=in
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
    MessageStop,
    Error,
}

// @table:protocols object=AnthropicSseEvent module=stream_fold_op protocol=anthropic_sse dir=in
pub const ANTHROPIC_SSE_EVENT_TABLE: &[(&str, AnthropicSseEventKind)] = &[
    ("message_start", AnthropicSseEventKind::MessageStart),
    (
        "content_block_start",
        AnthropicSseEventKind::ContentBlockStart,
    ),
    (
        "content_block_delta",
        AnthropicSseEventKind::ContentBlockDelta,
    ),
    (
        "content_block_stop",
        AnthropicSseEventKind::ContentBlockStop,
    ),
    ("message_delta", AnthropicSseEventKind::MessageDelta),
    ("message_stop", AnthropicSseEventKind::MessageStop),
    ("error", AnthropicSseEventKind::Error),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicDeltaKind {
    ThinkingDelta,
    TextDelta,
    InputJsonDelta,
}

// @table:protocols object=AnthropicDeltaKind module=stream_fold_op protocol=anthropic_delta dir=in
pub const ANTHROPIC_DELTA_KIND_TABLE: &[(&str, (AnthropicDeltaKind, AnthropicContentBlockKind))] =
    &[
        (
            "thinking_delta",
            (
                AnthropicDeltaKind::ThinkingDelta,
                AnthropicContentBlockKind::Thinking,
            ),
        ),
        (
            "text_delta",
            (
                AnthropicDeltaKind::TextDelta,
                AnthropicContentBlockKind::Text,
            ),
        ),
        (
            "input_json_delta",
            (
                AnthropicDeltaKind::InputJsonDelta,
                AnthropicContentBlockKind::ToolUse,
            ),
        ),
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
            (Some(i), Some(o)) => i.checked_add(o),
            _ => None,
        },
    })
}

pub fn fold_anthropic_json_response(
    data: &Value,
    names: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    let mut acc = AnthropicStreamAccumulator::new();
    let mut events = Vec::new();
    acc.stop = Some(validate_terminal(
        data,
        "stop_reason",
        ANTHROPIC_STOP_TABLE,
        false,
    )?);
    for block in array(data, "content")? {
        acc.start_block(block, None, names, &mut events)?;
        acc.stop_block(None, &mut events)?;
    }
    acc.output.usage = parse_anthropic_usage(data.get("usage"));
    acc.complete()?;
    events.push(acc.into_completed_event()?);
    Ok(events)
}

struct AnthropicTool {
    id: String,
    name: String,
    input: Option<BTreeMap<String, Value>>,
    partial: Option<String>,
}

#[derive(Default)]
pub struct AnthropicStreamAccumulator {
    output: StreamOutput,
    stop: Option<Terminal>,
    block: Option<(Option<u64>, Option<AnthropicContentBlockKind>)>,
    last_closed_index: Option<u64>,
    current_tool: Option<AnthropicTool>,
}

impl AnthropicStreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    fn start_block(
        &mut self,
        block: &Value,
        index: Option<u64>,
        names: &BTreeMap<String, String>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), RetryError> {
        if self.block.is_some() {
            return Err(invalid("overlapping content blocks"));
        }
        let kind = lookup(ANTHROPIC_CONTENT_BLOCK_TABLE, identity(block, "type")?);
        self.block = Some((index, kind));
        match kind {
            Some(AnthropicContentBlockKind::ToolUse) => {
                self.current_tool = Some(AnthropicTool {
                    id: identity(block, "id")?.into(),
                    name: decode_wire_tool_name(identity(block, "name")?, names, true),
                    input: block
                        .get("input")
                        .map(|v| {
                            v.as_object()
                                .map(|m| m.clone().into_iter().collect())
                                .ok_or_else(|| invalid("tool input must be an object"))
                        })
                        .transpose()?,
                    partial: None,
                });
            }
            Some(AnthropicContentBlockKind::Text) => {
                let text = string(block, "text")?;
                if !text.is_empty() {
                    self.output.push_text(text, out);
                }
            }
            Some(AnthropicContentBlockKind::Thinking) => {
                let delta = string(block, "thinking")?;
                if !delta.is_empty() {
                    out.push(ModelEvent::ReasoningDelta {
                        delta: delta.into(),
                    });
                }
            }
            None => {}
        }
        Ok(())
    }

    fn stop_block(
        &mut self,
        index: Option<u64>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), RetryError> {
        let (started, _) = self
            .block
            .take()
            .ok_or_else(|| invalid("block stop without start"))?;
        if started != index {
            return Err(invalid("content block index mismatch"));
        }
        if index.is_some() {
            self.last_closed_index = index;
        }
        if let Some(tool) = self.current_tool.take() {
            let arguments = match tool.partial {
                Some(raw) => parse_object_json_args(&raw)?,
                None => tool.input.ok_or_else(|| invalid("missing tool input"))?,
            };
            self.output.push_call(
                ToolCall {
                    call_id: tool.id,
                    name: tool.name,
                    arguments,
                },
                out,
            )?;
        }
        Ok(())
    }

    fn complete(&mut self) -> Result<(), RetryError> {
        if self.block.is_some() {
            return Err(incomplete("unfinished content block"));
        }
        if matches!(self.stop, Some(Terminal::ToolUse)) && self.output.calls.is_empty() {
            return Err(invalid("tool_use stop without a tool call"));
        }
        self.output.advance(Frame::Complete)
    }

    pub fn fold_sse_event(
        &mut self,
        evt: &Value,
        names: &BTreeMap<String, String>,
    ) -> Result<Vec<ModelEvent>, RetryError> {
        let Some(kind) = lookup(ANTHROPIC_SSE_EVENT_TABLE, identity(evt, "type")?) else {
            return Ok(vec![]);
        };
        self.output.advance(Frame::Data)?;
        let index = evt
            .get("index")
            .map(|v| v.as_u64().ok_or_else(|| invalid("invalid block index")))
            .transpose()?;
        // Indexed blocks are sequential. Standalone deltas may omit the index.
        if matches!((index, self.last_closed_index), (Some(i), Some(last)) if i <= last) {
            return Err(invalid("event for a closed content block"));
        }
        let mut out = Vec::new();
        match kind {
            AnthropicSseEventKind::MessageStart => {
                let message = evt["message"]
                    .as_object()
                    .ok_or_else(|| invalid("missing message"))?;
                self.output.usage = parse_anthropic_usage(message.get("usage"));
            }
            AnthropicSseEventKind::ContentBlockStart => {
                self.start_block(&evt["content_block"], index, names, &mut out)?;
                self.output.first_token(&mut out);
            }
            AnthropicSseEventKind::ContentBlockDelta => {
                let delta = &evt["delta"];
                let Some((kind, expected)) =
                    lookup(ANTHROPIC_DELTA_KIND_TABLE, identity(delta, "type")?)
                else {
                    return Ok(out);
                };
                if let Some((started, block)) = self.block {
                    if started != index || block != Some(expected) {
                        return Err(invalid("delta does not match content block"));
                    }
                }
                self.output.first_token(&mut out);
                match kind {
                    AnthropicDeltaKind::ThinkingDelta => {
                        let delta = string(delta, "thinking")?;
                        if !delta.is_empty() {
                            out.push(ModelEvent::ReasoningDelta {
                                delta: delta.into(),
                            });
                        }
                    }
                    AnthropicDeltaKind::TextDelta => {
                        self.output.push_text(string(delta, "text")?, &mut out)
                    }
                    AnthropicDeltaKind::InputJsonDelta => {
                        let tool = self
                            .current_tool
                            .as_mut()
                            .ok_or_else(|| invalid("input without tool_use"))?;
                        tool.partial
                            .get_or_insert_with(String::new)
                            .push_str(string(delta, "partial_json")?);
                    }
                }
            }
            AnthropicSseEventKind::ContentBlockStop => self.stop_block(index, &mut out)?,
            AnthropicSseEventKind::MessageDelta => {
                if let Some(delta) = evt.get("delta") {
                    self.stop = Some(validate_terminal(
                        delta,
                        "stop_reason",
                        ANTHROPIC_STOP_TABLE,
                        false,
                    )?);
                } else if evt["usage"].get("output_tokens").is_none() {
                    return Err(invalid("missing message delta"));
                }
                if let Some(tokens) = evt["usage"].get("output_tokens") {
                    let tokens = tokens
                        .as_u64()
                        .ok_or_else(|| invalid("invalid output_tokens"))?;
                    let usage = self.output.usage.get_or_insert(ModelUsage {
                        input_tokens: None,
                        output_tokens: None,
                        cached_input_tokens: None,
                        total_tokens: None,
                    });
                    usage.output_tokens = Some(tokens);
                    usage.total_tokens = usage.input_tokens.and_then(|i| i.checked_add(tokens));
                }
            }
            AnthropicSseEventKind::MessageStop => {
                let stop = validate_terminal(evt, "stop_reason", ANTHROPIC_STOP_TABLE, true)?;
                if evt.get("stop_reason").is_some() {
                    self.stop = Some(stop);
                }
                self.complete()?;
            }
            AnthropicSseEventKind::Error => return Err(provider_failure(evt)),
        }
        Ok(out)
    }

    pub fn into_completed_event(self) -> Result<ModelEvent, RetryError> {
        self.output.finish()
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

// @table:protocols object=ResponsesOutputItem module=stream_fold_op protocol=responses_output dir=in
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
    ResponseIncomplete,
    ResponseFailed,
}

// @table:protocols object=ResponsesSseEvent module=stream_fold_op protocol=responses_sse dir=in
pub const RESPONSES_SSE_EVENT_TABLE: &[(&str, ResponsesSseEventKind)] = &[
    (
        "response.output_text.delta",
        ResponsesSseEventKind::OutputTextDelta,
    ),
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
    (
        "response.output_item.added",
        ResponsesSseEventKind::OutputItemAdded,
    ),
    (
        "response.function_call_arguments.delta",
        ResponsesSseEventKind::FunctionCallArgsDelta,
    ),
    (
        "response.function_call_arguments.done",
        ResponsesSseEventKind::FunctionCallArgsDone,
    ),
    (
        "response.output_item.done",
        ResponsesSseEventKind::OutputItemDone,
    ),
    (
        "response.completed",
        ResponsesSseEventKind::ResponseCompleted,
    ),
    ("response.done", ResponsesSseEventKind::ResponseCompleted),
    (
        "response.incomplete",
        ResponsesSseEventKind::ResponseIncomplete,
    ),
    ("response.cancelled", ResponsesSseEventKind::ResponseFailed),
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
    data: &Value,
    names: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, RetryError> {
    let mut acc = ResponsesStreamAccumulator::new();
    let mut events = Vec::new();
    acc.complete(data, false, names, &mut events)?;
    events.push(acc.into_completed_event()?);
    Ok(events)
}

// Both wire identities remain bound until the whole response is consumed.
// Only the argument buffer is released when StreamOutput takes the parsed call.
struct ResponseCall {
    id: String,
    item_id: Option<String>,
    name: String,
    pending: Option<String>,
}

#[derive(Default)]
pub struct ResponsesStreamAccumulator {
    output: StreamOutput,
    calls: Vec<ResponseCall>,
    sse_tail: VecDeque<String>,
    emitted_reasoning_delta: bool,
}

impl ResponsesStreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    fn complete(
        &mut self,
        data: &Value,
        streaming: bool,
        names: &BTreeMap<String, String>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), RetryError> {
        validate_terminal(data, "status", RESPONSES_STATUS_TABLE, streaming)?;
        if !data["incomplete_details"].is_null() {
            return Err(incomplete("response has incomplete_details"));
        }
        if !streaming || data.get("output").is_some() {
            let items = array(data, "output")?;
            let emit_text = self.output.text.is_empty();
            let mut last_message = None;
            for item in items {
                if !streaming && item["type"] == "message" {
                    last_message = Some((self.output.text.len(), out.len()));
                }
                self.finish_item(item, names, emit_text, out)?;
            }
            // RCC can return several assistant messages and explicitly select the
            // final one. Never infer a selection from the contents of a message.
            if !streaming && !data["output_text"].is_null() {
                let declared = string(data, "output_text")?;
                let all = self.output.text.as_str();
                let selected = last_message.filter(|(start, _)| {
                    !declared.is_empty() && declared == &all[*start..]
                });
                // @table:decisions object=ResponsesText module=stream_fold
                let choices = [
                    (declared == all, None),
                    (selected.is_some(), selected),
                ];
                let (_, selection) = choices.into_iter().find(|(matches, _)| *matches)
                    .ok_or_else(|| invalid("output_text conflicts with response messages"))?;
                if let Some((start, index)) = selection {
                    self.output.text.drain(..start);
                    let tail = out.split_off(index);
                    out.retain(|event| !matches!(event, ModelEvent::TextDelta { .. }));
                    out.extend(tail);
                }
            }
        }
        if self.calls.iter().any(|call| call.pending.is_some()) {
            return Err(incomplete("unfinished function call"));
        }
        self.output.usage = parse_responses_usage(data.get("usage"));
        self.output.advance(Frame::Complete)
    }

    fn finish_item(
        &mut self,
        item: &Value,
        names: &BTreeMap<String, String>,
        emit_text: bool,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), RetryError> {
        let kind = lookup(RESPONSES_OUTPUT_ITEM_TABLE, identity(item, "type")?);
        if kind.is_some() && item.get("status").is_some() {
            validate_terminal(item, "status", RESPONSES_STATUS_TABLE, false)?;
        }
        match kind {
            Some(ResponsesOutputItemKind::FunctionCall) => self.finish_call(item, names, out)?,
            Some(ResponsesOutputItemKind::Message) => {
                for part in array(item, "content")? {
                    if identity(part, "type")? == "output_text" {
                        let text = string(part, "text")?;
                        if emit_text {
                            self.output.push_text(text, out);
                        }
                    }
                }
            }
            Some(ResponsesOutputItemKind::Reasoning) if item.get("summary").is_some() => {
                for summary in array(item, "summary")? {
                    let delta = string(summary, "text")?;
                    if !self.emitted_reasoning_delta && !delta.is_empty() {
                        out.push(ModelEvent::ReasoningDelta {
                            delta: delta.into(),
                        });
                    }
                }
                self.emitted_reasoning_delta = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_call(
        &mut self,
        item: &Value,
        names: &BTreeMap<String, String>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), RetryError> {
        let call = resolve_call(&mut self.calls, item, CallFrame::Finish)?;
        let raw = match (item.get("arguments"), call.pending.as_deref()) {
            (Some(_), _) => string(item, "arguments")?,
            (None, Some(buffer)) => buffer,
            // An identical args.done may refer only to the already folded deltas.
            (None, None) => return Ok(()),
        };
        self.output.push_call(
            ToolCall {
                call_id: call.id.clone(),
                name: decode_wire_tool_name(&call.name, names, true),
                arguments: parse_object_json_args(raw)?,
            },
            out,
        )?;
        call.pending = None;
        Ok(())
    }

    pub fn fold_sse_raw_line(
        &mut self,
        raw: &str,
        names: &BTreeMap<String, String>,
    ) -> Result<Vec<ModelEvent>, RetryError> {
        let evt: Value = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
        let event_type = identity(&evt, "type")?;
        let Some(kind) = lookup(RESPONSES_SSE_EVENT_TABLE, event_type) else {
            return Ok(vec![]); // Forward-compatible provider extensions.
        };
        self.output.advance(Frame::Data)?;
        if self.sse_tail.len() >= 3 {
            self.sse_tail.pop_front();
        }
        self.sse_tail.push_back(event_type.to_owned());
        let mut out = Vec::new();
        match kind {
            ResponsesSseEventKind::OutputTextDelta => {
                self.output.push_text(string(&evt, "delta")?, &mut out);
            }
            ResponsesSseEventKind::ReasoningTextDelta => {
                let delta = string(&evt, "delta")?;
                if !delta.is_empty() {
                    self.emitted_reasoning_delta = true;
                    out.push(ModelEvent::ReasoningDelta {
                        delta: delta.into(),
                    });
                }
            }
            ResponsesSseEventKind::OutputItemAdded => {
                let item = &evt["item"];
                let kind = lookup(RESPONSES_OUTPUT_ITEM_TABLE, identity(item, "type")?);
                if kind.is_some() {
                    self.output.first_token(&mut out);
                }
                if kind == Some(ResponsesOutputItemKind::FunctionCall) {
                    let call = resolve_call(&mut self.calls, item, CallFrame::Start)?;
                    call.pending = Some(match item.get("arguments") {
                        Some(_) => string(item, "arguments")?.into(),
                        None => String::new(),
                    });
                }
            }
            ResponsesSseEventKind::FunctionCallArgsDelta => {
                let call = resolve_call(&mut self.calls, &evt, CallFrame::Delta)?;
                call.pending
                    .as_mut()
                    .ok_or_else(|| invalid("arguments without pending function call"))?
                    .push_str(string(&evt, "delta")?);
            }
            ResponsesSseEventKind::FunctionCallArgsDone => {
                self.finish_call(&evt, names, &mut out)?
            }
            ResponsesSseEventKind::OutputItemDone => {
                self.finish_item(&evt["item"], names, self.output.text.is_empty(), &mut out)?;
            }
            ResponsesSseEventKind::ResponseCompleted => {
                validate_terminal(&evt, "status", RESPONSES_STATUS_TABLE, true)?;
                self.complete(&evt["response"], true, names, &mut out)?;
            }
            ResponsesSseEventKind::ResponseIncomplete => {
                return Err(incomplete("response.incomplete"))
            }
            ResponsesSseEventKind::ResponseFailed => {
                let mut err = provider_failure(&evt);
                let tail = self
                    .sse_tail
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" | ");
                err.message.push_str(&format!(" [sse_tail: {tail}]"));
                return Err(err);
            }
        }
        if !out.is_empty() {
            self.output.first_token(&mut out);
        }
        Ok(out)
    }

    pub fn into_completed_event(self) -> Result<ModelEvent, RetryError> {
        self.output.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallFrame {
    Start,
    Delta,
    Finish,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallPhase {
    Unknown,
    Pending,
    Finished,
}

// @table:transitions object=ResponsesFunctionCall module=stream_fold_op
const CALL_TRANSITIONS: &[TransitionRule<CallPhase, CallFrame>] = &[
    TransitionRule::new(CallPhase::Unknown, CallFrame::Start, CallPhase::Pending),
    TransitionRule::new(CallPhase::Unknown, CallFrame::Finish, CallPhase::Finished),
    TransitionRule::new(CallPhase::Pending, CallFrame::Delta, CallPhase::Pending),
    TransitionRule::new(CallPhase::Pending, CallFrame::Finish, CallPhase::Finished),
    TransitionRule::new(CallPhase::Finished, CallFrame::Finish, CallPhase::Finished),
];

fn resolve_call<'a>(
    calls: &'a mut Vec<ResponseCall>,
    item: &Value,
    frame: CallFrame,
) -> Result<&'a mut ResponseCall, RetryError> {
    let id = optional_id(item, "call_id")?;
    let item_id = optional_id(item, "item_id")?;
    let output_id = optional_id(item, "id")?;
    if item_id.zip(output_id).is_some_and(|(a, b)| a != b) {
        return Err(invalid("conflicting output item ids"));
    }
    let item_id = item_id.or(output_id);
    let key = id
        .or(item_id)
        .ok_or_else(|| invalid("missing function call identity"))?;
    let name = optional_id(item, "name")?;
    let mut matches = calls.iter().enumerate().filter(|(_, call)| {
        [id, item_id]
            .into_iter()
            .flatten()
            .any(|v| call.id == v || call.item_id.as_deref() == Some(v))
    });
    let existing = matches.next();
    if matches.next().is_some() {
        return Err(invalid("ambiguous function call identity"));
    }
    let phase = match existing {
        None => CallPhase::Unknown,
        Some((_, call)) if call.pending.is_some() => CallPhase::Pending,
        Some(_) => CallPhase::Finished,
    };
    let next = table_evaluate_transition(phase, frame, CALL_TRANSITIONS, |_, _| {
        "unexpected function call frame"
    })
    .map_err(invalid)?;
    if let Some((i, call)) = existing {
        if id.is_some_and(|v| v != call.id)
            || item_id
                .zip(call.item_id.as_deref())
                .is_some_and(|(a, b)| a != b)
            || name.is_some_and(|v| v != call.name)
        {
            return Err(invalid("conflicting function call identity"));
        }
        let call = &mut calls[i];
        if call.item_id.is_none() {
            call.item_id = item_id.map(str::to_owned);
        }
        return Ok(call);
    }
    // A standalone terminal has no earlier arguments to reference.
    if next == CallPhase::Finished && item.get("arguments").is_none() {
        return Err(invalid("missing function arguments"));
    }
    let index = calls.len();
    calls.push(ResponseCall {
        id: key.into(),
        item_id: item_id.map(str::to_owned),
        name: name.ok_or_else(|| invalid("missing function name"))?.into(),
        pending: None,
    });
    Ok(&mut calls[index])
}

// ---------------------------------------------------------------------------
// 3. AGY CLI Subprocess Policy, CLI Args, Prompt, Tool Step & Quota Tables
// ---------------------------------------------------------------------------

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

// @table:protocols object=AgyToolStepStateMap module=stream_fold_op protocol=agy_tool_step dir=in
pub const AGY_TOOL_STEP_STATE_TABLE: &[(&str, AgyToolStepState)] = &[
    ("ACTIVE", AgyToolStepState::Active),
    ("DONE", AgyToolStepState::Done),
    ("ERROR", AgyToolStepState::Error),
];

pub const AGY_WRITE_TOOL_NAME_TABLE: &[&str] = &[
    "write_file",
    "write_to_file",
    "edit_file",
    "replace_file_content",
    "multi_replace_file_content",
    "sed_file",
    "notebook_edit",
];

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
pub enum AgyTurnAction {
    Preserve,
    FinishDelegated,
    CheckAuthority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyAutoCloseRule {
    pub is_terminal_status: Option<bool>,
    pub is_parked_status: Option<bool>,
    pub owner_changed_from_holder: Option<bool>,
    pub has_live_children: Option<bool>,
    pub action: AgyTurnAction,
}

// @table:decisions object=AgyAutoCloseRule module=stream_fold_op
pub const AGY_AUTO_CLOSE_DECISION_TABLE: &[AgyAutoCloseRule] = &[
    AgyAutoCloseRule {
        is_terminal_status: Some(true),
        is_parked_status: None,
        owner_changed_from_holder: None,
        has_live_children: None,
        action: AgyTurnAction::Preserve,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(true),
        owner_changed_from_holder: None,
        has_live_children: None,
        action: AgyTurnAction::Preserve,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(true),
        has_live_children: None,
        action: AgyTurnAction::Preserve,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(false),
        has_live_children: Some(true),
        action: AgyTurnAction::FinishDelegated,
    },
    AgyAutoCloseRule {
        is_terminal_status: Some(false),
        is_parked_status: Some(false),
        owner_changed_from_holder: Some(false),
        has_live_children: Some(false),
        action: AgyTurnAction::CheckAuthority,
    },
];

pub fn agy_turn_action(
    latest_snap: &TaskSnapshot,
    holder: &str,
    has_live_children: bool,
) -> AgyTurnAction {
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
        .expect("complete AGY turn disposition table").action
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
        assert!(e1.unwrap().iter().any(|e| matches!(e, ModelEvent::FirstToken)));
        ant.fold_sse_event(
            &json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"q\":\"ok\"}"}}),
            &wire_map,
        ).unwrap();
        let e3 = ant.fold_sse_event(&json!({"type":"content_block_stop"}), &wire_map).unwrap();
        assert!(e3
            .iter()
            .any(|e| matches!(e, ModelEvent::ToolCall { call } if call.name == "code.search")));
        ant.fold_sse_event(&json!({"type":"message_stop"}), &wire_map).unwrap();
        assert!(matches!(ant.into_completed_event().unwrap(), ModelEvent::Completed { .. }));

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
        assert!(err.message.contains("quota exceeded") && err.message.contains("[sse_tail:"));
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
