//! Pure Responses & Anthropic SSE/JSON response decoders, timing computation, and `decode_sse_batch_chip`.

use crate::context::budget::estimate_json_value_chars;
use crate::ports::{ModelEvent, ModelStepOutput, ModelTiming, Protocol, StepError, ToolCall, Usage};
use crate::protocol::tool_wire::decode_wire_tool_name;
use crate::table_util::select;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamPhase {
    #[default]
    Reading,
    TerminalReceived,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamFrame {
    Data,
    Complete,
    Eof,
}

#[derive(Clone, Copy)]
pub enum TerminalKind {
    Success,
    ToolUse,
    Incomplete,
    Failed,
}

pub const RESPONSES_STATUS_TABLE: &[(&str, TerminalKind)] = &[
    ("completed", TerminalKind::Success),
    ("incomplete", TerminalKind::Incomplete),
    ("in_progress", TerminalKind::Incomplete),
    ("queued", TerminalKind::Incomplete),
    ("failed", TerminalKind::Failed),
    ("cancelled", TerminalKind::Failed),
];

pub const ANTHROPIC_STOP_TABLE: &[(&str, TerminalKind)] = &[
    ("end_turn", TerminalKind::Success),
    ("stop_sequence", TerminalKind::Success),
    ("tool_use", TerminalKind::ToolUse),
    ("max_tokens", TerminalKind::Incomplete),
    ("model_context_window_exceeded", TerminalKind::Incomplete),
    ("pause_turn", TerminalKind::Incomplete),
    ("refusal", TerminalKind::Failed),
];

const STREAM_TRANSITIONS: &[(StreamPhase, StreamFrame, StreamPhase)] = &[
    (StreamPhase::Reading, StreamFrame::Data, StreamPhase::Reading),
    (
        StreamPhase::Reading,
        StreamFrame::Complete,
        StreamPhase::TerminalReceived,
    ),
    (
        StreamPhase::TerminalReceived,
        StreamFrame::Eof,
        StreamPhase::Done,
    ),
];

fn advance_stream_phase(current: StreamPhase, frame: StreamFrame) -> Result<StreamPhase, StepError> {
    select(STREAM_TRANSITIONS, |(from, on, _)| *from == current && *on == frame)
        .map(|(_, _, to)| *to)
        .ok_or_else(|| match frame {
            StreamFrame::Eof => incomplete("EOF before completion event"),
            _ => invalid("unexpected event after stream completion"),
        })
}

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    select(table, |(k, _)| *k == key).map(|(_, v)| *v)
}

pub fn invalid(message: impl Into<String>) -> StepError {
    StepError::new("provider.parse", message, false)
}

fn incomplete(message: &str) -> StepError {
    StepError::new("provider.incomplete", message, true)
}

fn provider_failure(data: &Value) -> StepError {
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
    StepError::new(
        "provider.stream_error",
        message,
        select(TRANSIENT, |k| Some(*k) == kind).is_some(),
    )
}

enum TerminalRead {
    RejectObject,
    Failure,
    ExplicitCompletion,
    ReadStatus,
}

const TERMINAL_READ: &[(fn(&Value, &str, bool) -> bool, TerminalRead)] = &[
    (|v, _, _| !v.is_object(), TerminalRead::RejectObject),
    (
        |v, _, _| v.is_object() && (!v["error"].is_null() || v["type"] == "error"),
        TerminalRead::Failure,
    ),
    (
        |v, key, optional| {
            v.is_object()
                && v["error"].is_null()
                && v["type"] != "error"
                && optional
                && v.get(key).is_none()
        },
        TerminalRead::ExplicitCompletion,
    ),
    (
        |v, key, optional| {
            v.is_object()
                && v["error"].is_null()
                && v["type"] != "error"
                && (!optional || v.get(key).is_some())
        },
        TerminalRead::ReadStatus,
    ),
];

fn validate_terminal(
    data: &Value,
    field: &str,
    table: &[(&str, TerminalKind)],
    optional: bool,
) -> Result<Option<TerminalKind>, StepError> {
    let row = select(TERMINAL_READ, |r| r.0(data, field, optional))
        .expect("terminal read includes mutually-exclusive partition");
    match row.1 {
        TerminalRead::RejectObject => return Err(invalid("expected terminal object")),
        TerminalRead::Failure => return Err(provider_failure(data)),
        TerminalRead::ExplicitCompletion => return Ok(None),
        TerminalRead::ReadStatus => {}
    }
    let value = identity(data, field)?;
    match lookup(table, value) {
        Some(t @ (TerminalKind::Success | TerminalKind::ToolUse)) => Ok(Some(t)),
        Some(TerminalKind::Incomplete) => Err(incomplete(value)),
        Some(TerminalKind::Failed) => Err(provider_failure(data)),
        None => Err(invalid(format!("unknown {field}: {value}"))),
    }
}

fn array<'a>(obj: &'a Value, key: &str) -> Result<&'a Vec<Value>, StepError> {
    obj[key]
        .as_array()
        .ok_or_else(|| invalid(format!("expected array: {key}")))
}

fn string<'a>(obj: &'a Value, key: &str) -> Result<&'a str, StepError> {
    obj[key]
        .as_str()
        .ok_or_else(|| invalid(format!("expected string: {key}")))
}

fn identity<'a>(obj: &'a Value, key: &str) -> Result<&'a str, StepError> {
    let value = string(obj, key)?;
    if value.trim().is_empty() {
        return Err(invalid(format!("empty {key}")));
    }
    Ok(value)
}

fn optional_id<'a>(obj: &'a Value, key: &str) -> Result<Option<&'a str>, StepError> {
    obj.get(key).map(|_| identity(obj, key)).transpose()
}

fn parse_object_json_args(raw: &str) -> Result<BTreeMap<String, Value>, StepError> {
    serde_json::from_str(raw).map_err(|e| invalid(format!("invalid tool arguments: {e}")))
}

#[derive(Default)]
struct StreamOutput {
    phase: StreamPhase,
    text: String,
    calls: Vec<ToolCall>,
    usage: Option<Usage>,
    first: bool,
}

impl StreamOutput {
    fn advance(&mut self, frame: StreamFrame) -> Result<(), StepError> {
        self.phase = advance_stream_phase(self.phase, frame)?;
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

    fn push_call(&mut self, call: ToolCall, out: &mut Vec<ModelEvent>) -> Result<(), StepError> {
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

    fn finish(mut self) -> Result<ModelEvent, StepError> {
        self.advance(StreamFrame::Eof)?;
        Ok(ModelEvent::Completed {
            text: self.text,
            tool_calls: self.calls,
            usage: self.usage,
        })
    }
}

// ---------------------------------------------------------------------------
// 1. Anthropic Messages API Stream & JSON Decoder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicContentBlockKind {
    Thinking,
    Text,
    ToolUse,
}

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
    ("content_block_stop", AnthropicSseEventKind::ContentBlockStop),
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
            (AnthropicDeltaKind::TextDelta, AnthropicContentBlockKind::Text),
        ),
        (
            "input_json_delta",
            (
                AnthropicDeltaKind::InputJsonDelta,
                AnthropicContentBlockKind::ToolUse,
            ),
        ),
    ];

pub fn parse_anthropic_usage(u: Option<&Value>) -> Option<Usage> {
    let obj = u?.as_object()?;
    let input_tokens = obj.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = obj.get("output_tokens").and_then(|v| v.as_u64());
    let cached_input_tokens = obj.get("cache_read_input_tokens").and_then(|v| v.as_u64());
    if input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(Usage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens: match (input_tokens, output_tokens) {
            (Some(i), Some(o)) => i.checked_add(o),
            _ => None,
        },
    })
}

pub fn decode_anthropic_json_response(
    data: &Value,
    names: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, StepError> {
    let mut acc = AnthropicStreamDecoder::new();
    let mut events = Vec::new();
    acc.stop = validate_terminal(data, "stop_reason", ANTHROPIC_STOP_TABLE, false)?;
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
pub struct AnthropicStreamDecoder {
    output: StreamOutput,
    stop: Option<TerminalKind>,
    block: Option<(Option<u64>, Option<AnthropicContentBlockKind>)>,
    last_closed_index: Option<u64>,
    current_tool: Option<AnthropicTool>,
}

impl AnthropicStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn start_block(
        &mut self,
        block: &Value,
        index: Option<u64>,
        names: &BTreeMap<String, String>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), StepError> {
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
    ) -> Result<(), StepError> {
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

    fn complete(&mut self) -> Result<(), StepError> {
        const DENIALS: &[(fn(&AnthropicStreamDecoder) -> bool, fn() -> StepError)] = &[
            (
                |s| s.block.is_some(),
                || incomplete("unfinished content block"),
            ),
            (
                |s| {
                    s.block.is_none()
                        && matches!(s.stop, Some(TerminalKind::ToolUse))
                        && s.output.calls.is_empty()
                },
                || invalid("tool_use stop without a tool call"),
            ),
        ];
        if let Some((_, error)) = select(DENIALS, |r| r.0(self)) {
            return Err(error());
        }
        self.output.advance(StreamFrame::Complete)
    }

    pub fn fold_sse_event(
        &mut self,
        evt: &Value,
        names: &BTreeMap<String, String>,
    ) -> Result<Vec<ModelEvent>, StepError> {
        let Some(kind) = lookup(ANTHROPIC_SSE_EVENT_TABLE, identity(evt, "type")?) else {
            return Ok(vec![]);
        };
        self.output.advance(StreamFrame::Data)?;
        let index = evt
            .get("index")
            .map(|v| v.as_u64().ok_or_else(|| invalid("invalid block index")))
            .transpose()?;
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
                    self.stop =
                        validate_terminal(delta, "stop_reason", ANTHROPIC_STOP_TABLE, false)?;
                } else if evt["usage"].get("output_tokens").is_none() {
                    return Err(invalid("missing message delta"));
                }
                if let Some(tokens) = evt["usage"].get("output_tokens") {
                    let tokens = tokens
                        .as_u64()
                        .ok_or_else(|| invalid("invalid output_tokens"))?;
                    let usage = self.output.usage.get_or_insert(Usage::default());
                    usage.output_tokens = Some(tokens);
                    usage.total_tokens = usage.input_tokens.and_then(|i| i.checked_add(tokens));
                }
            }
            AnthropicSseEventKind::MessageStop => {
                if let Some(stop) = validate_terminal(evt, "stop_reason", ANTHROPIC_STOP_TABLE, true)?
                {
                    self.stop = Some(stop);
                }
                self.complete()?;
            }
            AnthropicSseEventKind::Error => return Err(provider_failure(evt)),
        }
        Ok(out)
    }

    pub fn into_completed_event(self) -> Result<ModelEvent, StepError> {
        self.output.finish()
    }
}

// ---------------------------------------------------------------------------
// 2. OpenAI / Codex Responses API Stream & JSON Decoder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsesOutputItemKind {
    Message,
    FunctionCall,
    Reasoning,
}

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

pub fn parse_responses_usage(u: Option<&Value>) -> Option<Usage> {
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
    Some(Usage {
        input_tokens,
        output_tokens,
        cached_input_tokens,
        total_tokens,
    })
}

pub fn decode_responses_json_response(
    data: &Value,
    names: &BTreeMap<String, String>,
) -> Result<Vec<ModelEvent>, StepError> {
    let mut acc = ResponsesStreamDecoder::new();
    let mut events = Vec::new();
    acc.complete(data, false, names, &mut events)?;
    events.push(acc.into_completed_event()?);
    Ok(events)
}

struct ResponseCall {
    id: String,
    item_id: Option<String>,
    name: String,
    pending: Option<String>,
}

#[derive(Default)]
pub struct ResponsesStreamDecoder {
    output: StreamOutput,
    calls: Vec<ResponseCall>,
    sse_tail: VecDeque<String>,
    emitted_reasoning_delta: bool,
}

enum TextSelection {
    All,
    LastMessage,
}

const RESPONSE_TEXT: &[(fn(&str, &str, Option<&str>) -> bool, TextSelection)] = &[
    (|declared, all, _| declared == all, TextSelection::All),
    (
        |declared, all, last| declared != all && !declared.is_empty() && Some(declared) == last,
        TextSelection::LastMessage,
    ),
];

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

const CALL_TRANSITIONS: &[(CallPhase, CallFrame, CallPhase)] = &[
    (CallPhase::Unknown, CallFrame::Start, CallPhase::Pending),
    (CallPhase::Unknown, CallFrame::Finish, CallPhase::Finished),
    (CallPhase::Pending, CallFrame::Delta, CallPhase::Pending),
    (CallPhase::Pending, CallFrame::Finish, CallPhase::Finished),
    (CallPhase::Finished, CallFrame::Finish, CallPhase::Finished),
];

fn resolve_call<'a>(
    calls: &'a mut Vec<ResponseCall>,
    item: &Value,
    frame: CallFrame,
) -> Result<&'a mut ResponseCall, StepError> {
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
    let next = select(CALL_TRANSITIONS, |(from, on, _)| *from == phase && *on == frame)
        .map(|(_, _, to)| *to)
        .ok_or_else(|| invalid("unexpected function call frame"))?;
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

impl ResponsesStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn complete(
        &mut self,
        data: &Value,
        streaming: bool,
        names: &BTreeMap<String, String>,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), StepError> {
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
            if !streaming && !data["output_text"].is_null() {
                let declared = string(data, "output_text")?;
                let all = self.output.text.as_str();
                let last = last_message.map(|(start, _)| &all[start..]);
                let (_, selection) = select(RESPONSE_TEXT, |r| r.0(declared, all, last))
                    .ok_or_else(|| invalid("output_text conflicts with response messages"))?;
                if let TextSelection::LastMessage = selection {
                    let (start, index) = last_message.expect("selected message has text boundary");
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
        self.output.advance(StreamFrame::Complete)
    }

    fn finish_item(
        &mut self,
        item: &Value,
        names: &BTreeMap<String, String>,
        emit_text: bool,
        out: &mut Vec<ModelEvent>,
    ) -> Result<(), StepError> {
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
    ) -> Result<(), StepError> {
        let call = resolve_call(&mut self.calls, item, CallFrame::Finish)?;
        let raw = match (item.get("arguments"), call.pending.as_deref()) {
            (Some(_), _) => string(item, "arguments")?,
            (None, Some(buffer)) => buffer,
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
    ) -> Result<Vec<ModelEvent>, StepError> {
        let evt: Value = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
        let event_type = identity(&evt, "type")?;
        let Some(kind) = lookup(RESPONSES_SSE_EVENT_TABLE, event_type) else {
            return Ok(vec![]);
        };
        self.output.advance(StreamFrame::Data)?;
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

    pub fn into_completed_event(self) -> Result<ModelEvent, StepError> {
        self.output.finish()
    }
}

/// Cold read-only policy configuring protocol batch stream decoding & throughput estimation.
#[derive(Debug, Clone, Copy)]
pub struct ProtocolDecodePolicy {
    pub chars_per_estimated_token_x10: u64,
    pub min_stream_window_ms: u64,
}

pub const DEFAULT_PROTOCOL_DECODE_POLICY: ProtocolDecodePolicy = ProtocolDecodePolicy {
    chars_per_estimated_token_x10: 35, // 3.5 chars/token
    min_stream_window_ms: 250,
};

/// Computes normalized throughput & cache hit timing with zero JSON re-serialization.
pub fn compute_model_timing_with_policy(
    policy: &ProtocolDecodePolicy,
    model: &str,
    text: &str,
    tool_calls: &[ToolCall],
    usage: Option<&Usage>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> ModelTiming {
    let u_out = usage.and_then(|u| u.output_tokens).unwrap_or(0);
    let ttft_ms = first_token_ms.unwrap_or(duration_ms);
    let stream_ms = duration_ms.saturating_sub(ttft_ms);
    let chars_per_tok = (policy.chars_per_estimated_token_x10.max(1) as f64) / 10.0;
    let (output_tokens, estimated) = if u_out > 0 {
        (u_out, false)
    } else {
        let mut gen_chars = text.chars().count();
        for tc in tool_calls {
            let arg_chars: usize = tc
                .arguments
                .iter()
                .map(|(k, v)| k.chars().count() + 3 + estimate_json_value_chars(v))
                .sum::<usize>()
                + 2
                + tc.arguments.len().saturating_sub(1);
            gen_chars += tc.name.len() + arg_chars;
        }
        let est = ((gen_chars as f64 / chars_per_tok).ceil() as u64)
            .max(if gen_chars > 0 { 1 } else { 0 });
        (est, true)
    };
    let tokens_per_sec = if output_tokens > 0 {
        let denom_ms = if stream_ms >= policy.min_stream_window_ms {
            stream_ms
        } else {
            duration_ms.max(1)
        };
        ((output_tokens as f64 / (denom_ms as f64 / 1000.0)) * 10.0).round() / 10.0
    } else {
        0.0
    };
    let cached_input_tokens = usage.and_then(|u| u.cached_input_tokens);
    let input_tokens = usage.and_then(|u| u.input_tokens);
    let cache_hit_rate = match (input_tokens, cached_input_tokens) {
        (Some(inp), Some(cached)) if inp > 0 => {
            Some(((cached as f64 / inp as f64) * 1000.0).round() / 10.0)
        }
        (Some(inp), None) if inp > 0 => Some(0.0),
        _ => None,
    };
    ModelTiming {
        model: model.to_string(),
        duration_ms,
        first_token_ms,
        output_tokens,
        tokens_per_sec,
        estimated,
        cached_input_tokens,
        input_tokens,
        cache_hit_rate,
    }
}

/// Computes normalized throughput & cache hit timing using `DEFAULT_PROTOCOL_DECODE_POLICY`.
pub fn compute_model_timing(
    model: &str,
    text: &str,
    tool_calls: &[ToolCall],
    usage: Option<&Usage>,
    duration_ms: u64,
    first_token_ms: Option<u64>,
) -> ModelTiming {
    compute_model_timing_with_policy(
        &DEFAULT_PROTOCOL_DECODE_POLICY,
        model,
        text,
        tool_calls,
        usage,
        duration_ms,
        first_token_ms,
    )
}

// ---------------------------------------------------------------------------
// DecodeSseBatchChip: FeedSseFrames -> FinalizeStreamOutcome -> ComputeModelTiming
// ---------------------------------------------------------------------------

/// Borrowed zero-copy batch input for `decode_sse_batch_chip`.
#[derive(Debug, Clone)]
pub struct SseDecodeBatchInput<'a> {
    pub protocol: Protocol,
    pub model: &'a str,
    pub sse_data_lines: &'a [&'a str],
    pub wire_to_internal_tools: &'a BTreeMap<String, String>,
    pub duration_ms: u64,
    pub first_token_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct FoldedStreamEvents {
    pub model: String,
    pub duration_ms: u64,
    pub first_token_ms: Option<u64>,
    pub reasoning: String,
    pub completed: ModelEvent,
}

#[derive(Debug, Clone)]
pub struct FinalizedStreamData {
    pub model: String,
    pub duration_ms: u64,
    pub first_token_ms: Option<u64>,
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
}

fn feed_sse_frames(
    _: &ProtocolDecodePolicy,
    input: SseDecodeBatchInput<'_>,
) -> Result<Box<FoldedStreamEvents>, String> {
    let mut reasoning = String::new();
    let completed = match input.protocol {
        Protocol::Anthropic => {
            let mut dec = AnthropicStreamDecoder::new();
            for line in input.sse_data_lines {
                let evt: Value = serde_json::from_str(line)
                    .map_err(|e| format!("provider.parse: {e}"))?;
                for ev in dec
                    .fold_sse_event(&evt, input.wire_to_internal_tools)
                    .map_err(|e| e.to_string())?
                {
                    if let ModelEvent::ReasoningDelta { delta } = ev {
                        reasoning.push_str(&delta);
                    }
                }
            }
            dec.into_completed_event().map_err(|e| e.to_string())?
        }
        Protocol::Responses | Protocol::CodexResponses => {
            let mut dec = ResponsesStreamDecoder::new();
            for line in input.sse_data_lines {
                for ev in dec
                    .fold_sse_raw_line(line, input.wire_to_internal_tools)
                    .map_err(|e| e.to_string())?
                {
                    if let ModelEvent::ReasoningDelta { delta } = ev {
                        reasoning.push_str(&delta);
                    }
                }
            }
            dec.into_completed_event().map_err(|e| e.to_string())?
        }
    };
    Ok(Box::new(FoldedStreamEvents {
        model: input.model.to_string(),
        duration_ms: input.duration_ms,
        first_token_ms: input.first_token_ms,
        reasoning,
        completed,
    }))
}

fn finalize_stream_outcome(
    _: &ProtocolDecodePolicy,
    folded: Box<FoldedStreamEvents>,
) -> Result<Box<FinalizedStreamData>, String> {
    match folded.completed {
        ModelEvent::Completed {
            text,
            tool_calls,
            usage,
        } => Ok(Box::new(FinalizedStreamData {
            model: folded.model,
            duration_ms: folded.duration_ms,
            first_token_ms: folded.first_token_ms,
            text,
            reasoning: folded.reasoning,
            tool_calls,
            usage,
        })),
        ModelEvent::Error { code, message, .. } => Err(format!("{code}: {message}")),
        other => Err(format!("provider.parse: unexpected terminal event {other:?}")),
    }
}

fn compute_decoded_timing(
    policy: &ProtocolDecodePolicy,
    finalized: Box<FinalizedStreamData>,
) -> Result<ModelStepOutput, String> {
    let timing = compute_model_timing_with_policy(
        policy,
        &finalized.model,
        &finalized.text,
        &finalized.tool_calls,
        finalized.usage.as_ref(),
        finalized.duration_ms,
        finalized.first_token_ms,
    );
    Ok(ModelStepOutput {
        text: finalized.text,
        reasoning: finalized.reasoning,
        tool_calls: finalized.tool_calls,
        usage: finalized.usage,
        timing,
    })
}

/// Compile-time wired borrowed SSE batch decoder chip producing `ModelStepOutput` + timing.
#[compile_chips(typed)]
pub fn decode_sse_batch_chip<'a>(
) -> impl CompositeChip<ProtocolDecodePolicy, SseDecodeBatchInput<'a>, ModelStepOutput> + 'a {
    StaticChain::bind_chips(
        "DecodeSseBatch",
        "sse_decode_batch_input",
        "model_step_output",
        [
            Chip::new(
                "FeedSseFrames",
                "sse_decode_batch_input",
                "folded_stream_events",
                Effect::Pure,
                feed_sse_frames,
            ),
            Chip::new(
                "FinalizeStreamOutcome",
                "folded_stream_events",
                "finalized_stream_data",
                Effect::Pure,
                finalize_stream_outcome,
            ),
            Chip::new(
                "ComputeModelTiming",
                "finalized_stream_data",
                "model_step_output",
                Effect::Pure,
                compute_decoded_timing,
            ),
        ],
    )
}
