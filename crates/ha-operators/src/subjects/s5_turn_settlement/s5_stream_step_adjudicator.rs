// @chip:circuit-pure
//! S5 Stream Step Output, Error Failover & Clock Anchor Adjudicator
//! (`S5_STREAM_STEP_ADJUDICATOR`):
//! pure, zero-IO, zero-wall-clock `#[appsdk_chip_compiler::compile_chips(typed)]`
//! `CompositeChip` circuits and deterministic helpers separating model output telemetry
//! normalization, empty-response/exit-contract step execution planning, and provider error
//! retry/failover/escalation synthesis from `crates/ha-runtime/src/turn_loop/stream/http_sse.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S5StreamStepOutputAdjudicator`:
//!    `NormalizeModelOutputTelemetry -> SynthesizePostDecisionOutputPlan`
//! 2. `S5StreamStepErrorAdjudicator`:
//!    `ClassifyAndResolveStreamErrorDecision -> SynthesizeStreamErrorSettlementPlan`

use crate::context_op::layers::TransientPrompt;
use crate::error_sample_op::ErrorSampleRecord;
use crate::fsm::object_coupling_table::OutputEffect;
use crate::fsm::{
    classify_turn_error_kind, TurnErrorDecision, TurnErrorKind, TurnOp, TurnStepCounters,
    TurnStepDecision,
};
use crate::stats_op::UsageLedgerRecord;
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, SecondsFormat, Utc};
use ha_types::{
    canonical_project_id, is_global_project, project_id_from_agent_key, ConsoleAgentRole,
    MessageRole, ModelMessage, ModelUsage, ToolCall, ToolDefinition,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Cold tunable policy parameters for live HTTP SSE stream step adjudication (replaceable in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStepPolicyTable {
    pub explicit_fail_excerpt_max_chars: usize,
    pub plain_text_trace_preview_max: usize,
    pub default_retry_base_delay_ms: u64,
}

// Policy defaults for StreamStepPolicy (single constant struct; not a row table).
pub const DEFAULT_STREAM_STEP_POLICY_TABLE: StreamStepPolicyTable = StreamStepPolicyTable {
    explicit_fail_excerpt_max_chars: 240,
    plain_text_trace_preview_max: 10,
    default_retry_base_delay_ms: 2_000,
};

// ---------------------------------------------------------------------------
// 1. Pure Helpers: Stat Project Resolution & Rotation Receipts
// ---------------------------------------------------------------------------

/// Resolves the canonical project ID attributed to usage telemetry for a live stream loop.
pub fn resolve_stream_stat_project_id_pure(
    holder: &str,
    snap_project_id: Option<&str>,
) -> String {
    let holder_proj = project_id_from_agent_key(holder);
    let use_holder = logic::and(
        !holder_proj.is_empty(),
        logic::and(!is_global_project(holder_proj), cmp::ne(holder_proj, "framework-monitor")),
    );
    mux::mux2_lazy(
        use_holder,
        (),
        |_| holder_proj.to_string(),
        |_| {
            snap_project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| canonical_project_id(s).to_string())
                .unwrap_or_else(|| holder_proj.to_string())
        },
    )
}

/// Pure `provider.failover` journal payload builder for empty-response or checkpoint-rotation switch.
pub fn build_empty_response_failover_journal_pure(
    from_provider: &str,
    from_model: &str,
    to_provider: &str,
    to_model: &str,
    reason_code: &str,
) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("fromProvider".into(), Value::String(from_provider.to_string())),
        ("fromModel".into(), Value::String(from_model.to_string())),
        ("toProvider".into(), Value::String(to_provider.to_string())),
        ("toModel".into(), Value::String(to_model.to_string())),
        ("error".into(), Value::String(reason_code.to_string())),
    ])
}

/// Pure `task.empty_response_retry` journal payload builder.
pub fn build_empty_response_retry_journal_pure(
    next_empty_count: u8,
    delay_secs: u64,
    reason_code: &str,
) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("attempt".into(), json!(next_empty_count)),
        ("delaySecs".into(), json!(delay_secs)),
        ("reason".into(), json!(reason_code)),
    ])
}

/// Returns `true` when `holder` belongs to a user-facing `Ceo` or `Explicit` console role.
pub fn is_user_facing_holder_key_pure(holder: &str) -> bool {
    crate::stats_op::is_user_facing_role(ConsoleAgentRole::from_agent_key(holder))
}


/// Pure accumulator folding `ModelEvent` stream chunks into `(text, streamed_text, reasoning, calls, usage, first_token_ms, finish_reason, saw_completed, err)`.
#[derive(Debug, Default)]
pub struct StreamAttemptEventFold {
    pub first_token_ms: Option<u64>,
    pub text: String,
    pub streamed_text: String,
    pub reasoning: String,
    pub calls: Vec<ToolCall>,
    pub usage: Option<ModelUsage>,
    pub finish_reason: Option<String>,
    pub saw_completed: bool,
    pub error: Option<(String, String, bool)>,
}

impl StreamAttemptEventFold {
    pub fn observe(&mut self, evt: ha_types::ModelEvent, elapsed_ms: u64) {
        let ha_types::ModelEvent::Error {
            code,
            message,
            retryable,
        } = evt
        else {
            let ha_types::ModelEvent::Completed {
                text,
                tool_calls,
                usage,
                finish_reason,
            } = evt
            else {
                let ha_types::ModelEvent::ReasoningDelta { delta } = evt else {
                    let ha_types::ModelEvent::TextDelta { delta } = evt else {
                        self.first_token_ms.get_or_insert(elapsed_ms);
                        return;
                    };
                    self.first_token_ms.get_or_insert(elapsed_ms);
                    self.streamed_text.push_str(&delta);
                    return;
                };
                self.first_token_ms.get_or_insert(elapsed_ms);
                self.reasoning.push_str(&delta);
                return;
            };
            self.first_token_ms.get_or_insert(elapsed_ms);
            self.saw_completed = true;
            self.text = text;
            self.calls = tool_calls;
            self.usage = usage;
            self.finish_reason = finish_reason;
            return;
        };
        self.error = Some((code, message, retryable));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamAttemptSettlementKind {
    SurfaceProviderError,
    RejectMissingTerminal,
    AcceptCompleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamAttemptSettlementRow {
    pub has_error: Option<bool>,
    pub saw_completed: Option<bool>,
    pub kind: StreamAttemptSettlementKind,
}

// @table:decisions object=StreamAttemptSettlement module=s5_stream_step_adjudicator
pub const STREAM_ATTEMPT_SETTLEMENT_TABLE: &[StreamAttemptSettlementRow] = &[
    StreamAttemptSettlementRow {
        has_error: Some(true),
        saw_completed: None,
        kind: StreamAttemptSettlementKind::SurfaceProviderError,
    },
    StreamAttemptSettlementRow {
        has_error: Some(false),
        saw_completed: Some(false),
        kind: StreamAttemptSettlementKind::RejectMissingTerminal,
    },
    StreamAttemptSettlementRow {
        has_error: Some(false),
        saw_completed: Some(true),
        kind: StreamAttemptSettlementKind::AcceptCompleted,
    },
];

/// Compact hot-port request for `S5StreamAttemptAdjudicator` (`8B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamAttemptSettlementRequest {
    pub duration_ms: u64,
}

/// Read-only context for `S5StreamAttemptAdjudicator`.
pub struct StreamAttemptSettlementContext<'a> {
    pub fold: &'a StreamAttemptEventFold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassifiedStreamAttempt {
    pub duration_ms: u64,
    pub kind: StreamAttemptSettlementKind,
}

#[derive(Debug, Clone)]
pub enum StreamAttemptSettlementOutcome {
    Settled {
        text: String,
        reasoning: String,
        calls: Vec<ToolCall>,
        usage: Option<ModelUsage>,
        duration_ms: u64,
        first_token_ms: Option<u64>,
        finish_reason: Option<String>,
    },
    Failed {
        code: String,
        message: String,
        retryable: bool,
    },
}

fn classify_stream_attempt_termination(
    ctx: &StreamAttemptSettlementContext<'_>,
    req: StreamAttemptSettlementRequest,
) -> Result<ClassifiedStreamAttempt, String> {
    let has_error = ctx.fold.error.is_some();
    let saw_completed = ctx.fold.saw_completed;
    let row = appsdk_table_engine::find_rule(STREAM_ATTEMPT_SETTLEMENT_TABLE, |r| {
        r.has_error.is_none_or(|v| cmp::eq(v, has_error))
            && r.saw_completed.is_none_or(|v| cmp::eq(v, saw_completed))
    })
    .map_err(|code| code.to_string())?
    .ok_or_else(|| "missing stream attempt settlement rule".to_string())?;
    Ok(ClassifiedStreamAttempt {
        duration_ms: req.duration_ms,
        kind: row.kind,
    })
}

fn synthesize_stream_attempt_outcome(
    ctx: &StreamAttemptSettlementContext<'_>,
    classified: ClassifiedStreamAttempt,
) -> Result<StreamAttemptSettlementOutcome, String> {
    let is_provider_error = cmp::eq(
        classified.kind,
        StreamAttemptSettlementKind::SurfaceProviderError,
    );
    let is_missing_terminal = cmp::eq(
        classified.kind,
        StreamAttemptSettlementKind::RejectMissingTerminal,
    );
    Ok(mux::mux2_lazy(
        is_provider_error,
        (),
        |_| {
            let (code, message, retryable) = ctx
                .fold
                .error
                .clone()
                .unwrap_or_else(|| ("provider.error".to_string(), "unknown provider error".to_string(), false));
            StreamAttemptSettlementOutcome::Failed {
                code,
                message,
                retryable,
            }
        },
        |_| {
            mux::mux2_lazy(
                is_missing_terminal,
                (),
                |_| StreamAttemptSettlementOutcome::Failed {
                    code: "provider.missing_terminal".to_string(),
                    message: "model stream ended without Completed or Error terminal event".to_string(),
                    retryable: true,
                },
                |_| {
                    let final_text = mux::mux2_lazy(
                        !ctx.fold.text.trim().is_empty(),
                        (),
                        |_| ctx.fold.text.clone(),
                        |_| ctx.fold.streamed_text.clone(),
                    );
                    StreamAttemptSettlementOutcome::Settled {
                        text: final_text,
                        reasoning: ctx.fold.reasoning.clone(),
                        calls: ctx.fold.calls.clone(),
                        usage: ctx.fold.usage.clone(),
                        duration_ms: classified.duration_ms,
                        first_token_ms: ctx.fold.first_token_ms,
                        finish_reason: ctx.fold.finish_reason.clone(),
                    }
                },
            )
        },
    ))
}

/// Compile-time wired S5 stream attempt termination adjudicator (rejects silent missing-terminal streams).
#[compile_chips(typed)]
pub fn s5_stream_attempt_adjudicator<'a>() -> impl CompositeChip<StreamAttemptSettlementContext<'a>, StreamAttemptSettlementRequest, StreamAttemptSettlementOutcome, > {
    StaticChain::bind_chips(
        "S5StreamAttemptAdjudicator",
        "stream_attempt_settlement_request",
        "stream_attempt_settlement_outcome",
        [
            Chip::new(
                "ClassifyStreamAttemptTermination",
                "stream_attempt_settlement_request",
                "classified_stream_attempt",
                Effect::Pure,
                classify_stream_attempt_termination,
            ),
            Chip::new(
                "SynthesizeStreamAttemptOutcome",
                "classified_stream_attempt",
                "stream_attempt_settlement_outcome",
                Effect::Pure,
                synthesize_stream_attempt_outcome,
            ),
        ],
    )
}

fn format_epoch_ms_secs_rfc3339(epoch_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(epoch_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

// ---------------------------------------------------------------------------
// 2. Circuit 1: S5StreamStepOutputAdjudicator
//    NormalizeModelOutputTelemetry -> SynthesizePostDecisionOutputPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S5StreamStepOutputAdjudicator` (`32B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStepOutputRequest {
    pub step_index: usize,
    pub call_latency_ms: u64,
    pub now_epoch_ms: i64,
    pub pending_rotation_active: bool,
    pub is_user_facing_holder: bool,
}

/// Declarative tool-call visibility policy for stream step output adjudication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamOutputToolCallVisibility {
    /// Pending checkpoint rotation compaction: mask tool calls and keep plain-text summary only.
    CompactionMaskTools,
    /// Normal stream step: preserve model tool calls verbatim.
    PassThroughTools,
}

// @table:decisions object=StreamOutputToolVisibility module=s5_stream_step_adjudicator
pub const STREAM_OUTPUT_TOOL_VISIBILITY_TABLE: &[(bool, StreamOutputToolCallVisibility)] = &[
    (true, StreamOutputToolCallVisibility::CompactionMaskTools),
    (false, StreamOutputToolCallVisibility::PassThroughTools),
];

// @table:decisions object=StreamOutputLedgerStatus module=s5_stream_step_adjudicator
pub const STREAM_OUTPUT_LEDGER_STATUS_TABLE: &[(bool, bool, Option<&str>)] = &[
    (true, true, None),
    (false, false, Some("UPSTREAM_EMPTY_RESPONSE")),
];

/// Declarative chat-preamble policy for user-facing `ExecuteToolCalls` steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamToolStepChatPolicy {
    AppendPreamble,
    SuppressPreamble,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamToolStepChatRow {
    pub is_user_facing_holder: Option<bool>,
    pub has_nonempty_text: Option<bool>,
    pub includes_terminal_exit_tool: Option<bool>,
    pub policy: StreamToolStepChatPolicy,
}

// @table:decisions object=StreamToolStepChatPolicy module=s5_stream_step_adjudicator
pub const STREAM_TOOL_STEP_CHAT_POLICY_TABLE: &[StreamToolStepChatRow] = &[
    StreamToolStepChatRow {
        is_user_facing_holder: Some(false),
        has_nonempty_text: None,
        includes_terminal_exit_tool: None,
        policy: StreamToolStepChatPolicy::SuppressPreamble,
    },
    StreamToolStepChatRow {
        is_user_facing_holder: Some(true),
        has_nonempty_text: Some(false),
        includes_terminal_exit_tool: None,
        policy: StreamToolStepChatPolicy::SuppressPreamble,
    },
    StreamToolStepChatRow {
        is_user_facing_holder: Some(true),
        has_nonempty_text: Some(true),
        includes_terminal_exit_tool: Some(true),
        policy: StreamToolStepChatPolicy::SuppressPreamble,
    },
    StreamToolStepChatRow {
        is_user_facing_holder: Some(true),
        has_nonempty_text: Some(true),
        includes_terminal_exit_tool: Some(false),
        policy: StreamToolStepChatPolicy::AppendPreamble,
    },
];

pub fn evaluate_stream_tool_step_chat_policy(
    is_user_facing_holder: bool,
    has_nonempty_text: bool,
    includes_terminal_exit_tool: bool,
) -> StreamToolStepChatPolicy {
    appsdk_table_engine::find_rule(STREAM_TOOL_STEP_CHAT_POLICY_TABLE, |r| {
        r.is_user_facing_holder
            .is_none_or(|v| v == is_user_facing_holder)
            && r.has_nonempty_text.is_none_or(|v| v == has_nonempty_text)
            && r.includes_terminal_exit_tool
                .is_none_or(|v| v == includes_terminal_exit_tool)
    })
    .expect("STREAM_TOOL_STEP_CHAT_POLICY_TABLE rules must be disjoint")
    .expect("STREAM_TOOL_STEP_CHAT_POLICY_TABLE must be exhaustive")
    .policy
}

/// Read-only context for `S5StreamStepOutputAdjudicator`.
pub struct StreamStepOutputContext<'a> {
    pub policy: &'a StreamStepPolicyTable,
    pub task_id: &'a str,
    pub holder: &'a str,
    pub stat_project_id: &'a str,
    pub stat_agent_cat: &'a str,
    pub stat_work_role: &'a str,
    pub resolved_provider_id: &'a str,
    pub resolved_key_id: &'a str,
    pub model_name: &'a str,
    pub text: &'a str,
    pub cleaned_text: &'a str,
    pub reasoning: &'a str,
    pub tool_calls: &'a [ToolCall],
    pub pending_rotation_active: bool,
    pub usage: Option<&'a ModelUsage>,
    pub round_model_timing: &'a Value,
    pub save_success_logs_enabled: bool,
    pub debug_request_id: Option<&'a str>,
    pub messages: &'a [ModelMessage],
    pub tools: &'a [ToolDefinition],
    pub turn_tool_trace: &'a [String],
    pub resolved_decision: Option<&'a TurnStepDecision>,
    pub failover_target: Option<(&'a str, &'a str)>,
}

#[derive(Debug, Clone)]
pub struct NormalizedOutputTelemetry {
    pub req: StreamStepOutputRequest,
    pub tool_call_visibility: StreamOutputToolCallVisibility,
    pub has_valid_response: bool,
    pub confirm_resume_and_inbox: bool,
    pub usage_record: UsageLedgerRecord,
    pub debug_exchange_data: Option<BTreeMap<String, Value>>,
    pub reasoning_journal_data: Option<BTreeMap<String, Value>>,
    pub text_journal_data: Option<BTreeMap<String, Value>>,
}

pub enum PostDecisionOutputActionPlan {
    PendingRotationHandledSeparately,
    FailoverEmptyResponse {
        failover_journal_data: BTreeMap<String, Value>,
    },
    RetryEmptyResponse {
        retry_receipt_data: BTreeMap<String, Value>,
        delay_secs: u64,
        next_prompt: Option<TransientPrompt>,
    },
    FailTerminalEmptyResponse {
        error_code: &'static str,
        error_summary: String,
        request_context: Value,
    },
    NudgeExitContract {
        assistant_msg: ModelMessage,
        next_prompt: TransientPrompt,
    },
    FailMissingExitContract {
        assistant_msg: ModelMessage,
        append_explicit_chat_text: Option<String>,
        checkpoint_summary: String,
        checkpoint_process: &'static str,
        return_failed_turn_to_creator: bool,
    },
    CompletePlainText {
        assistant_msg: ModelMessage,
        effect: OutputEffect,
        process_text: String,
    },
    ExecuteToolCalls {
        append_explicit_chat_text: Option<String>,
        assistant_msg: ModelMessage,
    },
}

pub struct StreamStepOutputPlan {
    pub has_valid_response: bool,
    pub confirm_resume_and_inbox: bool,
    pub usage_record: UsageLedgerRecord,
    pub debug_exchange_data: Option<BTreeMap<String, Value>>,
    pub reasoning_journal_data: Option<BTreeMap<String, Value>>,
    pub text_journal_data: Option<BTreeMap<String, Value>>,
    pub action: PostDecisionOutputActionPlan,
}

fn normalize_model_output_telemetry(
    ctx: &StreamStepOutputContext<'_>,
    req: StreamStepOutputRequest,
) -> Result<NormalizedOutputTelemetry, String> {
    let u_in = ctx.usage.and_then(|u| u.input_tokens).unwrap_or(0);
    let u_out = ctx.usage.and_then(|u| u.output_tokens).unwrap_or(0);
    let u_cached = ctx.usage.and_then(|u| u.cached_input_tokens).unwrap_or(0);
    let u_tot = ctx
        .usage
        .and_then(|u| u.total_tokens)
        .unwrap_or(u_in + u_out);

    let pending_rotation_active = ctx.pending_rotation_active || req.pending_rotation_active;
    let tool_call_visibility =
        appsdk_table_engine::find_rule(STREAM_OUTPUT_TOOL_VISIBILITY_TABLE, |r| {
            r.0 == pending_rotation_active
        })
        .map_err(|code| code.to_string())?
        .ok_or_else(|| "missing stream output tool visibility rule".to_string())?
        .1;
    let effective_tool_calls: &[ToolCall] = mux::mux2_lazy(
        cmp::eq(tool_call_visibility, StreamOutputToolCallVisibility::CompactionMaskTools),
        (),
        |_| &[][..],
        |_| ctx.tool_calls,
    );

    let has_valid_response = !(effective_tool_calls.is_empty() && ctx.text.trim().is_empty());
    let confirm_resume_and_inbox = has_valid_response && !pending_rotation_active;
    let ledger_status =
        appsdk_table_engine::find_rule(STREAM_OUTPUT_LEDGER_STATUS_TABLE, |r| {
            cmp::eq(r.0, has_valid_response)
        })
        .map_err(|code| code.to_string())?
        .ok_or_else(|| "missing stream output ledger status rule".to_string())?;

    let usage_record = UsageLedgerRecord {
        ts: format_epoch_ms_secs_rfc3339(req.now_epoch_ms),
        ts_ms: req.now_epoch_ms,
        provider_id: ctx.resolved_provider_id.to_string(),
        key_id: ctx.resolved_key_id.to_string(),
        model: ctx.model_name.to_string(),
        project_id: ctx.stat_project_id.to_string(),
        agent_key: ctx.holder.to_string(),
        agent_category: ctx.stat_agent_cat.to_string(),
        work_role: ctx.stat_work_role.to_string(),
        task_id: Some(ctx.task_id.to_string()),
        ok: ledger_status.1,
        error_code: ledger_status.2.map(str::to_string),
        input_tokens: u_in,
        output_tokens: u_out,
        cached_input_tokens: u_cached,
        total_tokens: u_tot,
        latency_ms: req.call_latency_ms,
        cache_slot: None,
        sticky_turn_state_hit: None,
    };

    let debug_exchange_data = ctx.save_success_logs_enabled.then(|| {
        let req_id = ctx.debug_request_id.unwrap_or("").to_string();
        let cache_hit = ctx.usage.and_then(|u| {
            let i = u.input_tokens?;
            let c = u.cached_input_tokens?;
            (i > 0).then(|| ((c as f64 / i as f64) * 1000.0).round() / 10.0)
        });
        let mut dbg_data = BTreeMap::new();
        dbg_data.insert("requestId".into(), Value::String(req_id));
        dbg_data.insert("taskId".into(), Value::String(ctx.task_id.to_string()));
        dbg_data.insert("agentKey".into(), Value::String(ctx.holder.to_string()));
        dbg_data.insert("phase".into(), Value::String("execution".into()));
        dbg_data.insert("model".into(), Value::String(ctx.model_name.to_string()));
        dbg_data.insert(
            "request".into(),
            json!({ "messages": ctx.messages, "tools": ctx.tools }),
        );
        dbg_data.insert(
            "response".into(),
            json!({
                "text": ctx.text,
                "toolCalls": effective_tool_calls,
                "usage": ctx.usage,
                "cacheHitRate": cache_hit,
                "timing": ctx.round_model_timing,
            }),
        );
        Some(dbg_data)
    }).flatten();

    let reasoning_journal_data = (!pending_rotation_active && !ctx.reasoning.trim().is_empty())
        .then(|| {
            BTreeMap::from([
                ("text".into(), Value::String(ctx.reasoning.to_string())),
                ("modelTiming".into(), ctx.round_model_timing.clone()),
            ])
        });

    let text_journal_data = (!pending_rotation_active && !ctx.text.is_empty()).then(|| {
        BTreeMap::from([
            ("text".into(), Value::String(ctx.text.to_string())),
            ("modelTiming".into(), ctx.round_model_timing.clone()),
        ])
    });

    Ok(NormalizedOutputTelemetry {
        req,
        tool_call_visibility,
        has_valid_response,
        confirm_resume_and_inbox,
        usage_record,
        debug_exchange_data,
        reasoning_journal_data,
        text_journal_data,
    })
}

fn synthesize_post_decision_output_plan(
    ctx: &StreamStepOutputContext<'_>,
    norm: NormalizedOutputTelemetry,
) -> Result<StreamStepOutputPlan, String> {
    let req = norm.req;
    let plain_assistant_msg = || ModelMessage {
        role: MessageRole::Assistant,
        content: ctx.text.to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    };

    let action = 'act: {
        let Some(decision) = ctx.resolved_decision else {
            break 'act PostDecisionOutputActionPlan::PendingRotationHandledSeparately;
        };
        let TurnStepDecision::TryFailoverOnEmptyResponse = decision else {
            let TurnStepDecision::RetryEmptyResponse {
                next_empty_count,
                delay_secs,
                append_nudge,
                nudge_text,
            } = decision
            else {
                let TurnStepDecision::FailTerminalEmptyResponse { max_retries } = decision else {
                    let TurnStepDecision::NudgeExitContract { nudge_text, .. } = decision else {
                        let TurnStepDecision::FailMissingExitContract { for_non_explicit } =
                            decision
                        else {
                            let TurnStepDecision::CompletePlainText(effect) = decision else {
                                let effective_tool_calls: &[ToolCall] = mux::mux2_lazy(
                                    cmp::eq(
                                        norm.tool_call_visibility,
                                        StreamOutputToolCallVisibility::CompactionMaskTools,
                                    ),
                                    (),
                                    |_| &[][..],
                                    |_| ctx.tool_calls,
                                );
                                let includes_terminal_exit_tool =
                                    effective_tool_calls.iter().any(|c| {
                                        ["turn.end", "task.close"].contains(&c.name.as_str())
                                    });
                                let append_explicit_chat_text = cmp::eq(
                                    evaluate_stream_tool_step_chat_policy(
                                        req.is_user_facing_holder,
                                        !ctx.cleaned_text.is_empty(),
                                        includes_terminal_exit_tool,
                                    ),
                                    StreamToolStepChatPolicy::AppendPreamble,
                                )
                                .then(|| ctx.cleaned_text.to_string());
                                break 'act PostDecisionOutputActionPlan::ExecuteToolCalls {
                                    append_explicit_chat_text,
                                    assistant_msg: ModelMessage {
                                        role: MessageRole::Assistant,
                                        content: ctx.text.to_string(),
                                        images: Vec::new(),
                                        tool_calls: effective_tool_calls.to_vec(),
                                        tool_call_id: None,
                                    },
                                };
                            };
                            let process_text = mux::mux2_lazy(
                                ctx.turn_tool_trace.is_empty(),
                                (),
                                |_| "直接模型推理并输出结论".to_string(),
                                |_| {
                                    let preview = ctx
                                        .turn_tool_trace
                                        .iter()
                                        .take(ctx.policy.plain_text_trace_preview_max)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(" → ");
                                    format!(
                                        "执行 {} 次工具调用：{preview}",
                                        ctx.turn_tool_trace.len()
                                    )
                                },
                            );
                            break 'act PostDecisionOutputActionPlan::CompletePlainText {
                                assistant_msg: plain_assistant_msg(),
                                effect: *effect,
                                process_text,
                            };
                        };
                        break 'act mux::mux2_lazy(
                            *for_non_explicit,
                            (),
                            |_| {
                                let issue_report = mux::mux2_lazy(
                                    !ctx.text.trim().is_empty(),
                                    (),
                                    |_| {
                                        format!(
                                            "执行方连续未调用停机合同工具（turn.end / ask.agent / permission.request），框架拒绝自动转换为审批，任务按契约违规显式失败：{}",
                                            ctx.text.trim()
                                        )
                                    },
                                    |_| {
                                        "执行方连续未调用停机合同工具且无输出，框架拒绝自动转换为审批，任务按契约违规显式失败。".to_string()
                                    },
                                );
                                PostDecisionOutputActionPlan::FailMissingExitContract {
                                    assistant_msg: plain_assistant_msg(),
                                    append_explicit_chat_text: None,
                                    checkpoint_summary: issue_report,
                                    checkpoint_process: "非显式执行方未调用合法收口工具，显式失败",
                                    return_failed_turn_to_creator: true,
                                }
                            },
                            |_| {
                                let append_explicit_chat_text =
                                    (!ctx.cleaned_text.is_empty()
                                        && req.is_user_facing_holder)
                                        .then(|| ctx.cleaned_text.to_string());
                                let fail_msg = mux::mux2_lazy(
                                    !ctx.cleaned_text.is_empty(),
                                    (),
                                    |_| {
                                        let excerpt: String = ctx
                                            .cleaned_text
                                            .chars()
                                            .take(ctx.policy.explicit_fail_excerpt_max_chars)
                                            .collect();
                                        format!(
                                            "显式 Agent 连续未调用合法收口工具（task.close / ask.user / task.create / task.handoff），框架拒绝自动转换为人类审批，任务显式失败：{excerpt}"
                                        )
                                    },
                                    |_| {
                                        "显式 Agent 连续未调用合法收口工具且无输出，框架拒绝自动转换为人类审批，任务显式失败。".to_string()
                                    },
                                );
                                PostDecisionOutputActionPlan::FailMissingExitContract {
                                    assistant_msg: plain_assistant_msg(),
                                    append_explicit_chat_text,
                                    checkpoint_summary: fail_msg,
                                    checkpoint_process: "未调用合法收口工具，框架拒绝兜底转换",
                                    return_failed_turn_to_creator: false,
                                }
                            },
                        );
                    };
                    break 'act PostDecisionOutputActionPlan::NudgeExitContract {
                        assistant_msg: plain_assistant_msg(),
                        next_prompt: TransientPrompt::ExitContract(*nudge_text),
                    };
                };
                let error_summary = format!(
                    "上游模型连续 {} 次返回空响应（无正文且无工具调用），任务未完成且拒绝伪装成功收口（已执行 {} 次工具调用）。",
                    max_retries,
                    ctx.turn_tool_trace.len()
                );
                let request_context = json!({
                    "messageCount": ctx.messages.len(),
                    "toolNames": ctx.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                    "stepIndex": req.step_index,
                });
                break 'act PostDecisionOutputActionPlan::FailTerminalEmptyResponse {
                    error_code: "UPSTREAM_EMPTY_RESPONSE",
                    error_summary,
                    request_context,
                };
            };
            break 'act PostDecisionOutputActionPlan::RetryEmptyResponse {
                retry_receipt_data: build_empty_response_retry_journal_pure(
                    *next_empty_count,
                    *delay_secs,
                    "upstream_empty_response",
                ),
                delay_secs: *delay_secs,
                next_prompt: (*append_nudge)
                    .then(|| TransientPrompt::EmptyResponse(*nudge_text)),
            };
        };
        let (to_pid, to_model) = ctx
            .failover_target
            .ok_or_else(|| "missing admitted backup endpoint".to_string())?;
        break 'act PostDecisionOutputActionPlan::FailoverEmptyResponse {
            failover_journal_data: build_empty_response_failover_journal_pure(
                ctx.resolved_provider_id,
                ctx.model_name,
                to_pid,
                to_model,
                "consecutive_empty_responses",
            ),
        };
    };

    Ok(StreamStepOutputPlan {
        has_valid_response: norm.has_valid_response,
        confirm_resume_and_inbox: norm.confirm_resume_and_inbox,
        usage_record: norm.usage_record,
        debug_exchange_data: norm.debug_exchange_data,
        reasoning_journal_data: norm.reasoning_journal_data,
        text_journal_data: norm.text_journal_data,
        action,
    })
}

/// Compile-time wired S5 model output telemetry & step execution planner.
#[compile_chips(typed)]
pub fn s5_stream_step_output_adjudicator<'a>() -> impl CompositeChip<StreamStepOutputContext<'a>, StreamStepOutputRequest, StreamStepOutputPlan, > {
    StaticChain::bind_chips(
        "S5StreamStepOutputAdjudicator",
        "stream_step_output_request",
        "stream_step_output_plan",
        [
            Chip::new(
                "NormalizeModelOutputTelemetry",
                "stream_step_output_request",
                "normalized_output_telemetry",
                Effect::Pure,
                normalize_model_output_telemetry,
            ),
            Chip::new(
                "SynthesizePostDecisionOutputPlan",
                "normalized_output_telemetry",
                "stream_step_output_plan",
                Effect::Pure,
                synthesize_post_decision_output_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Circuit 2: S5StreamStepErrorAdjudicator
//    ClassifyAndResolveStreamErrorDecision -> SynthesizeStreamErrorSettlementPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S5StreamStepErrorAdjudicator` (`24B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStepErrorRequest {
    pub call_latency_ms: u64,
    pub now_epoch_ms: i64,
    pub has_backup_candidate: bool,
    pub aborted: bool,
}

/// Read-only context for `S5StreamStepErrorAdjudicator`.
pub struct StreamStepErrorContext<'a> {
    pub policy: &'a StreamStepPolicyTable,
    pub counters_before: TurnStepCounters,
    pub is_design_member: bool,
    pub error_code: &'a str,
    pub error_message: &'a str,
    pub error_retryable: bool,
    pub task_id: &'a str,
    pub holder: &'a str,
    pub stat_project_id: &'a str,
    pub stat_agent_cat: &'a str,
    pub stat_work_role: &'a str,
    pub resolved_provider_id: &'a str,
    pub resolved_key_id: &'a str,
    pub model_name: &'a str,
    pub base_url: &'a str,
    pub message_count: usize,
    pub tools: &'a [ToolDefinition],
    pub tried_providers_after_insert: &'a [String],
    pub sample_id_suffix: &'a str,
    pub failover_target: Option<(&'a str, &'a str)>,
    pub max_transient_retries: usize,
    pub transient_retries_before_failover: usize,
}

#[derive(Debug, Clone)]
pub struct ResolvedStreamErrorDecision {
    pub req: StreamStepErrorRequest,
    pub error_kind: TurnErrorKind,
    pub decision: TurnErrorDecision,
    pub turn_op: TurnOp,
    pub next_counters: TurnStepCounters,
}

#[derive(Debug, Clone)]
pub enum StreamErrorFollowUpPlan {
    Abort,
    RetryContinue,
    FailoverContinue {
        error_sample: ErrorSampleRecord,
        failover_journal_base: BTreeMap<String, Value>,
    },
    FailTerminalBreak {
        error_summary: String,
        request_context: Value,
    },
}

#[derive(Debug, Clone)]
pub struct StreamStepErrorPlan {
    pub error_kind: TurnErrorKind,
    pub turn_op: TurnOp,
    pub next_counters: TurnStepCounters,
    pub retry_backoff_attempt_and_base_ms: Option<(usize, u64)>,
    pub record_provider_failure_outcome: bool,
    pub failed_usage_record: Option<UsageLedgerRecord>,
    pub follow_up: StreamErrorFollowUpPlan,
}

fn turn_op_for_error_decision(decision: &TurnErrorDecision) -> TurnOp {
    let TurnErrorDecision::Abort = decision else {
        let TurnErrorDecision::FailTerminal = decision else {
            let TurnErrorDecision::Retry = decision else {
                return TurnOp::Failover;
            };
            return TurnOp::Retry;
        };
        return TurnOp::Fail;
    };
    TurnOp::Abort
}

fn classify_and_resolve_stream_error_decision(
    ctx: &StreamStepErrorContext<'_>,
    req: StreamStepErrorRequest,
) -> Result<ResolvedStreamErrorDecision, String> {
    let error_kind = classify_turn_error_kind(ctx.error_code, ctx.error_message);
    let plan = ctx.counters_before.error_plan_with_tunables(
        error_kind,
        ctx.error_retryable,
        ctx.is_design_member,
        req.aborted,
        ctx.max_transient_retries,
        ctx.transient_retries_before_failover,
    );
    let decision = plan.resolve(req.has_backup_candidate, req.aborted);
    let turn_op = turn_op_for_error_decision(&decision);
    let mut next_counters = ctx.counters_before;
    next_counters.transition(turn_op)?;
    Ok(ResolvedStreamErrorDecision {
        req,
        error_kind,
        decision,
        turn_op,
        next_counters,
    })
}

fn stream_error_retry_backoff(
    decision: &TurnErrorDecision,
    used: usize,
    base_delay_ms: u64,
) -> Option<(usize, u64)> {
    let TurnErrorDecision::Retry = decision else {
        let TurnErrorDecision::Failover { delay_secs } = decision else {
            return None;
        };
        return (*delay_secs > 0).then_some((used.max(1), base_delay_ms));
    };
    Some((used.max(1), base_delay_ms))
}

fn stream_error_records_provider_failure(decision: &TurnErrorDecision) -> bool {
    let TurnErrorDecision::FailTerminal = decision else {
        let TurnErrorDecision::Failover { .. } = decision else {
            return false;
        };
        return true;
    };
    true
}

fn synthesize_stream_error_settlement_plan(
    ctx: &StreamStepErrorContext<'_>,
    resolved: ResolvedStreamErrorDecision,
) -> Result<StreamStepErrorPlan, String> {
    let req = resolved.req;
    let step_index = resolved.next_counters.step_index;
    let retry_backoff_attempt_and_base_ms = stream_error_retry_backoff(
        &resolved.decision,
        resolved.next_counters.retry_budget.used(),
        ctx.policy.default_retry_base_delay_ms,
    );
    let record_provider_failure_outcome =
        stream_error_records_provider_failure(&resolved.decision);

    let ts_str = format_epoch_ms_secs_rfc3339(req.now_epoch_ms);
    let build_failed_usage = || UsageLedgerRecord {
        ts: ts_str.clone(),
        ts_ms: req.now_epoch_ms,
        provider_id: ctx.resolved_provider_id.to_string(),
        key_id: ctx.resolved_key_id.to_string(),
        model: ctx.model_name.to_string(),
        project_id: ctx.stat_project_id.to_string(),
        agent_key: ctx.holder.to_string(),
        agent_category: ctx.stat_agent_cat.to_string(),
        work_role: ctx.stat_work_role.to_string(),
        task_id: Some(ctx.task_id.to_string()),
        ok: false,
        error_code: Some(ctx.error_code.to_string()),
        input_tokens: 0,
        output_tokens: 0,
        cached_input_tokens: 0,
        total_tokens: 0,
        latency_ms: req.call_latency_ms,
        cache_slot: None,
        sticky_turn_state_hit: None,
    };

    let tool_names: Vec<String> = ctx.tools.iter().map(|t| t.name.clone()).collect();

    let (failed_usage_record, follow_up) = 'settle: {
        let TurnErrorDecision::Abort = &resolved.decision else {
            let TurnErrorDecision::Retry = &resolved.decision else {
                let TurnErrorDecision::Failover { .. } = &resolved.decision else {
                    let error_summary = format!(
                        "Provider 执行失败（provider={} model={} kind={:?} code={}）：{}",
                        ctx.resolved_provider_id,
                        ctx.model_name,
                        resolved.error_kind,
                        ctx.error_code,
                        ctx.error_message
                    );
                    let request_context = json!({
                        "messageCount": ctx.message_count,
                        "toolNames": tool_names,
                        "stepIndex": step_index,
                        "baseUrl": ctx.base_url,
                        "errorKind": resolved.error_kind,
                    });
                    break 'settle (
                        Some(build_failed_usage()),
                        StreamErrorFollowUpPlan::FailTerminalBreak {
                            error_summary,
                            request_context,
                        },
                    );
                };
                let (to_pid, to_model) = ctx
                    .failover_target
                    .ok_or_else(|| "missing admitted backup endpoint".to_string())?;
                let error_sample = ErrorSampleRecord {
                    sample_id: format!("err-{}-{}", req.now_epoch_ms, ctx.sample_id_suffix),
                    ts: ts_str.clone(),
                    ts_ms: req.now_epoch_ms,
                    phase: "execution.failover".into(),
                    code: ctx.error_code.to_string(),
                    message: ctx.error_message.to_string(),
                    retryable: ctx.error_retryable,
                    provider_id: ctx.resolved_provider_id.to_string(),
                    key_id: ctx.resolved_key_id.to_string(),
                    model: ctx.model_name.to_string(),
                    task_id: Some(ctx.task_id.to_string()),
                    agent_key: Some(ctx.holder.to_string()),
                    project_id: Some(ctx.stat_project_id.to_string()),
                    tried_providers: ctx.tried_providers_after_insert.to_vec(),
                    request_context: Some(json!({
                        "messageCount": ctx.message_count,
                        "toolNames": tool_names,
                        "stepIndex": step_index,
                        "baseUrl": ctx.base_url,
                    })),
                    raw_response_tail: Vec::new(),
                };
                let failover_journal_base = BTreeMap::from([
                    (
                        "fromProvider".into(),
                        Value::String(ctx.resolved_provider_id.to_string()),
                    ),
                    ("fromModel".into(), Value::String(ctx.model_name.to_string())),
                    ("toProvider".into(), Value::String(to_pid.to_string())),
                    ("toModel".into(), Value::String(to_model.to_string())),
                    ("errorKind".into(), json!(resolved.error_kind)),
                    ("error".into(), Value::String(ctx.error_message.to_string())),
                ]);
                break 'settle (
                    Some(build_failed_usage()),
                    StreamErrorFollowUpPlan::FailoverContinue {
                        error_sample,
                        failover_journal_base,
                    },
                );
            };
            break 'settle (None, StreamErrorFollowUpPlan::RetryContinue);
        };
        break 'settle (None, StreamErrorFollowUpPlan::Abort);
    };

    Ok(StreamStepErrorPlan {
        error_kind: resolved.error_kind,
        turn_op: resolved.turn_op,
        next_counters: resolved.next_counters,
        retry_backoff_attempt_and_base_ms,
        record_provider_failure_outcome,
        failed_usage_record,
        follow_up,
    })
}

/// Compile-time wired S5 stream step error classification & failover/escalation planner.
#[compile_chips(typed)]
pub fn s5_stream_step_error_adjudicator<'a>() -> impl CompositeChip<StreamStepErrorContext<'a>, StreamStepErrorRequest, StreamStepErrorPlan, > {
    StaticChain::bind_chips(
        "S5StreamStepErrorAdjudicator",
        "stream_step_error_request",
        "stream_step_error_plan",
        [
            Chip::new(
                "ClassifyAndResolveStreamErrorDecision",
                "stream_step_error_request",
                "resolved_stream_error_decision",
                Effect::Pure,
                classify_and_resolve_stream_error_decision,
            ),
            Chip::new(
                "SynthesizeStreamErrorSettlementPlan",
                "resolved_stream_error_decision",
                "stream_step_error_plan",
                Effect::Pure,
                synthesize_stream_error_settlement_plan,
            ),
        ],
    )
}

