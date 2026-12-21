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

use crate::context_op::build_step_clock_anchor;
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
    pub step_clock_anchor_min_secs: u64,
    pub explicit_fail_excerpt_max_chars: usize,
    pub plain_text_trace_preview_max: usize,
    pub default_retry_base_delay_ms: u64,
}

// Policy defaults for StreamStepPolicy (single constant struct; not a row table).
pub const DEFAULT_STREAM_STEP_POLICY_TABLE: StreamStepPolicyTable = StreamStepPolicyTable {
    step_clock_anchor_min_secs: 600,
    explicit_fail_excerpt_max_chars: 240,
    plain_text_trace_preview_max: 10,
    default_retry_base_delay_ms: 2_000,
};

// ---------------------------------------------------------------------------
// 1. Pure Helpers: Stat Project Resolution, Clock Anchor & Rotation Receipts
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

/// Pure step clock anchor injector controlled by `policy.step_clock_anchor_min_secs`.
pub fn maybe_build_step_clock_anchor_message_pure(
    policy: &StreamStepPolicyTable,
    pending_rotation_active: bool,
    step_retries: usize,
    step_index: usize,
    elapsed_secs: u64,
    turn_count: u64,
    step_iso: &str,
) -> Option<ModelMessage> {
    let blocked = logic::or3(
        pending_rotation_active,
        step_retries > 0,
        logic::or(
            step_index <= 1,
            elapsed_secs < policy.step_clock_anchor_min_secs,
        ),
    );
    let Some(()) = logic::not(blocked).then_some(()) else {
        return None;
    };
    let anchor = build_step_clock_anchor(turn_count, step_index, step_iso, Some(elapsed_secs));
    Some(ModelMessage {
        role: MessageRole::User,
        content: anchor,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    })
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


/// Pure accumulator folding `ModelEvent` stream chunks into `(text, reasoning, calls, usage, first_token_ms, err)`.
#[derive(Debug, Default)]
pub struct StreamAttemptEventFold {
    pub first_token_ms: Option<u64>,
    pub text: String,
    pub reasoning: String,
    pub calls: Vec<ToolCall>,
    pub usage: Option<ModelUsage>,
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
            } = evt
            else {
                let ha_types::ModelEvent::ReasoningDelta { delta } = evt else {
                    self.first_token_ms.get_or_insert(elapsed_ms);
                    return;
                };
                self.first_token_ms.get_or_insert(elapsed_ms);
                self.reasoning.push_str(&delta);
                return;
            };
            self.first_token_ms.get_or_insert(elapsed_ms);
            self.text = text;
            self.calls = tool_calls;
            self.usage = usage;
            return;
        };
        self.error = Some((code, message, retryable));
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOutputToolVisibilityRow {
    pub pending_rotation_active: bool,
    pub visibility: StreamOutputToolCallVisibility,
}

// @table:decisions object=StreamOutputToolVisibility module=s5_stream_step_adjudicator
pub const STREAM_OUTPUT_TOOL_VISIBILITY_TABLE: &[StreamOutputToolVisibilityRow] = &[
    StreamOutputToolVisibilityRow {
        pending_rotation_active: true,
        visibility: StreamOutputToolCallVisibility::CompactionMaskTools,
    },
    StreamOutputToolVisibilityRow {
        pending_rotation_active: false,
        visibility: StreamOutputToolCallVisibility::PassThroughTools,
    },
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
            r.pending_rotation_active == pending_rotation_active
        })
        .map_err(|code| code.to_string())?
        .ok_or_else(|| "missing stream output tool visibility rule".to_string())?
        .visibility;
    let effective_tool_calls: &[ToolCall] = mux::mux2_lazy(
        cmp::eq(tool_call_visibility, StreamOutputToolCallVisibility::CompactionMaskTools),
        (),
        |_| &[][..],
        |_| ctx.tool_calls,
    );

    let has_valid_response = !(effective_tool_calls.is_empty() && ctx.text.trim().is_empty());
    let confirm_resume_and_inbox = has_valid_response && !pending_rotation_active;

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
        ok: true,
        error_code: None,
        input_tokens: u_in,
        output_tokens: u_out,
        cached_input_tokens: u_cached,
        total_tokens: u_tot,
        latency_ms: req.call_latency_ms,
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
    let plan = ctx.counters_before.error_plan(
        error_kind,
        ctx.error_retryable,
        ctx.is_design_member,
        req.aborted,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_policy_table_replacement_steers_clock_anchor_and_fail_excerpt_and_retry_base() {
        let custom = StreamStepPolicyTable {
            step_clock_anchor_min_secs: 30,
            explicit_fail_excerpt_max_chars: 6,
            plain_text_trace_preview_max: 2,
            default_retry_base_delay_ms: 750,
        };
        assert!(maybe_build_step_clock_anchor_message_pure(
            &DEFAULT_STREAM_STEP_POLICY_TABLE,
            false,
            0,
            2,
            45,
            1,
            "2026-12-15T00:00:45Z",
        )
        .is_none());
        assert!(maybe_build_step_clock_anchor_message_pure(
            &custom,
            false,
            0,
            2,
            45,
            1,
            "2026-12-15T00:00:45Z",
        )
        .is_some());

        let decision = TurnStepDecision::FailMissingExitContract {
            for_non_explicit: false,
        };
        let timing = json!({ "durationMs": 100 });
        let out_ctx = StreamStepOutputContext {
            policy: &custom,
            task_id: "task-1",
            holder: "proj-a:explicit",
            stat_project_id: "proj-a",
            stat_agent_cat: "explicit",
            stat_work_role: "interaction",
            resolved_provider_id: "p1",
            resolved_key_id: "k1",
            model_name: "gpt-5.4",
            text: "1234567890",
            cleaned_text: "1234567890",
            reasoning: "",
            tool_calls: &[],
            pending_rotation_active: false,
            usage: None,
            round_model_timing: &timing,
            save_success_logs_enabled: false,
            debug_request_id: None,
            messages: &[],
            tools: &[],
            turn_tool_trace: &["a".into(), "b".into(), "c".into()],
            resolved_decision: Some(&decision),
            failover_target: None,
        };
        let out_plan = s5_stream_step_output_adjudicator()
            .run(
                &out_ctx,
                StreamStepOutputRequest {
                    step_index: 1,
                    call_latency_ms: 120,
                    now_epoch_ms: 1_760_000_000_000,
                    pending_rotation_active: false,
                    is_user_facing_holder: true,
                },
            )
            .expect("output plan");
        let PostDecisionOutputActionPlan::FailMissingExitContract {
            checkpoint_summary,
            append_explicit_chat_text,
            ..
        } = out_plan.action
        else {
            panic!("expected FailMissingExitContract");
        };
        assert_eq!(append_explicit_chat_text.as_deref(), Some("1234567890"));
        assert!(checkpoint_summary.ends_with("：123456"));

        let mut counters = TurnStepCounters::default();
        counters.transition(TurnOp::CompactContext).unwrap();
        counters.transition(TurnOp::CallModel).unwrap();
        let err_ctx = StreamStepErrorContext {
            policy: &custom,
            counters_before: counters,
            is_design_member: false,
            error_code: "provider.network",
            error_message: "connection reset",
            error_retryable: true,
            task_id: "task-1",
            holder: "proj-a:implicit",
            stat_project_id: "proj-a",
            stat_agent_cat: "implicit",
            stat_work_role: "orchestration",
            resolved_provider_id: "p1",
            resolved_key_id: "k1",
            model_name: "gpt-5.4",
            base_url: "http://127.0.0.1:4444/v1",
            message_count: 3,
            tools: &[],
            tried_providers_after_insert: &["p1".into()],
            sample_id_suffix: "abc123",
            failover_target: None,
        };
        let err_plan = s5_stream_step_error_adjudicator()
            .run(
                &err_ctx,
                StreamStepErrorRequest {
                    call_latency_ms: 50,
                    now_epoch_ms: 1_760_000_000_000,
                    has_backup_candidate: false,
                    aborted: false,
                },
            )
            .expect("error plan");
        assert_eq!(err_plan.turn_op, TurnOp::Retry);
        assert_eq!(err_plan.retry_backoff_attempt_and_base_ms, Some((1, 750)));
    }

    #[test]
    fn compaction_masks_tool_calls_via_declarative_table() {
        let timing = json!({ "durationMs": 42 });
        let tool_calls = vec![ToolCall {
            call_id: "call_1".into(),
            name: "fs.read".into(),
            arguments: BTreeMap::from([("path".into(), json!("Cargo.toml"))]),
        }];
        let out_ctx = StreamStepOutputContext {
            policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
            task_id: "task-compact",
            holder: "proj-a:implicit",
            stat_project_id: "proj-a",
            stat_agent_cat: "implicit",
            stat_work_role: "orchestration",
            resolved_provider_id: "p1",
            resolved_key_id: "k1",
            model_name: "gpt-5.4",
            text: "",
            cleaned_text: "",
            reasoning: "thinking",
            tool_calls: &tool_calls,
            pending_rotation_active: true,
            usage: None,
            round_model_timing: &timing,
            save_success_logs_enabled: true,
            debug_request_id: Some("req-1"),
            messages: &[],
            tools: &[],
            turn_tool_trace: &[],
            resolved_decision: None,
            failover_target: None,
        };
        let plan = s5_stream_step_output_adjudicator()
            .run(
                &out_ctx,
                StreamStepOutputRequest {
                    step_index: 2,
                    call_latency_ms: 42,
                    now_epoch_ms: 1_760_000_000_000,
                    pending_rotation_active: true,
                    is_user_facing_holder: false,
                },
            )
            .expect("compaction output plan");
        assert!(
            !plan.has_valid_response,
            "masked tool calls with empty text must not count as valid compaction summary"
        );
        let dbg = plan.debug_exchange_data.expect("debug exchange");
        assert_eq!(dbg["response"]["toolCalls"], json!([]));
    }

    #[test]
    fn step_progress_and_failover_reset_backoff_attempt_to_one() {
        let mut c = TurnStepCounters::default();
        c.transition(TurnOp::CallModel).unwrap();
        c.transition(TurnOp::Retry).unwrap();
        c.transition(TurnOp::CallModel).unwrap();
        c.transition(TurnOp::Retry).unwrap();
        c.transition(TurnOp::CallModel).unwrap();
        c.transition(TurnOp::Retry).unwrap();
        assert_eq!((c.retry_budget.used(), c.step_retries), (3, 3));

        // Failover uses attempt 1 (base delay) rather than cumulative retry_budget.
        c.transition(TurnOp::CallModel).unwrap();
        let err_ctx_failover = StreamStepErrorContext {
            policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
            counters_before: c,
            is_design_member: false,
            error_code: "provider.stream_error",
            error_message: "unexpected EOF",
            error_retryable: true,
            task_id: "task-reset",
            holder: "proj-a:implicit",
            stat_project_id: "proj-a",
            stat_agent_cat: "implicit",
            stat_work_role: "orchestration",
            resolved_provider_id: "p1",
            resolved_key_id: "k1",
            model_name: "minimax-m4",
            base_url: "http://127.0.0.1:4444/v1",
            message_count: 3,
            tools: &[],
            tried_providers_after_insert: &["p1".into()],
            sample_id_suffix: "fo1",
            failover_target: Some(("p2", "backup-model")),
        };
        let fo_plan = s5_stream_step_error_adjudicator()
            .run(
                &err_ctx_failover,
                StreamStepErrorRequest {
                    call_latency_ms: 60_000,
                    now_epoch_ms: 1_760_000_000_000,
                    has_backup_candidate: true,
                    aborted: false,
                },
            )
            .expect("failover plan");
        assert_eq!(fo_plan.turn_op, TurnOp::Failover);
        // The failover consumes the submission-wide budget, so the backoff keeps escalating
        // instead of restarting the 2s curve and re-labelling itself "attempt 1".
        assert_eq!(
            fo_plan.retry_backoff_attempt_and_base_ms,
            Some((4, DEFAULT_STREAM_STEP_POLICY_TABLE.default_retry_base_delay_ms))
        );
        assert_eq!(fo_plan.next_counters.step_retries, 0);

        // ExecuteTools progress on step 1 resets the per-step counters only; the retry budget
        // stays consumed so one turn cannot retry 10x per tool step.
        let mut after_exec = fo_plan.next_counters;
        after_exec.transition(TurnOp::CallModel).unwrap();
        after_exec.transition(TurnOp::ExecuteTools).unwrap();
        after_exec.after_output(false, false).unwrap();
        after_exec.transition(TurnOp::CallModel).unwrap();
        assert_eq!((after_exec.retry_budget.used(), after_exec.step_retries), (4, 0));

        let step2_ctx = StreamStepErrorContext {
            counters_before: after_exec,
            tried_providers_after_insert: &["p2".into()],
            failover_target: None,
            ..err_ctx_failover
        };
        let step2_plan = s5_stream_step_error_adjudicator()
            .run(
                &step2_ctx,
                StreamStepErrorRequest {
                    call_latency_ms: 60_000,
                    now_epoch_ms: 1_760_000_001_000,
                    has_backup_candidate: false,
                    aborted: false,
                },
            )
            .expect("step 2 retry plan");
        assert_eq!(step2_plan.turn_op, TurnOp::Retry);
        // The budget carries over from step 1 (4 used) and this retry makes 5; the backoff
        // therefore continues at attempt 5 instead of restarting at 1.
        assert_eq!(step2_plan.next_counters.retry_budget.used(), 5);
        assert_eq!(step2_plan.next_counters.step_retries, 1);
        assert_eq!(
            step2_plan.retry_backoff_attempt_and_base_ms,
            Some((5, DEFAULT_STREAM_STEP_POLICY_TABLE.default_retry_base_delay_ms))
        );

        // Client 4xx (e.g. 400/404 model_not_found / unsupported) switches backup immediately (0ms backoff).
        let mut client4xx_counters = TurnStepCounters::default();
        client4xx_counters.transition(TurnOp::CallModel).unwrap();
        let client4xx_ctx = StreamStepErrorContext {
            counters_before: client4xx_counters,
            error_code: "provider.404",
            error_message: "model is not supported on this endpoint",
            error_retryable: false,
            failover_target: Some(("p2", "backup-model")),
            ..err_ctx_failover
        };
        let client4xx_plan = s5_stream_step_error_adjudicator()
            .run(
                &client4xx_ctx,
                StreamStepErrorRequest {
                    call_latency_ms: 42,
                    now_epoch_ms: 1_760_000_002_000,
                    has_backup_candidate: true,
                    aborted: false,
                },
            )
            .expect("client 4xx instant failover plan");
        assert_eq!(client4xx_plan.turn_op, TurnOp::Failover);
        assert_eq!(client4xx_plan.retry_backoff_attempt_and_base_ms, None);
        assert!(client4xx_plan.record_provider_failure_outcome);
    }

    #[test]
    fn tech_master_holder_key_is_user_facing() {
        assert!(is_user_facing_holder_key_pure("proj-a:tech_master"));
    }

    #[test]
    fn terminal_exit_tool_step_suppresses_redundant_chat_preamble() {
        let timing = json!({ "durationMs": 42 });
        let run_case = |is_user_facing_holder: bool, cleaned_text: &str, tool_name: &str| {
            let tool_calls = vec![ToolCall {
                call_id: "call_1".into(),
                name: tool_name.into(),
                arguments: BTreeMap::new(),
            }];
            let out_ctx = StreamStepOutputContext {
                policy: &DEFAULT_STREAM_STEP_POLICY_TABLE,
                task_id: "task-preamble",
                holder: "proj-a:tech_master",
                stat_project_id: "proj-a",
                stat_agent_cat: "tech_master",
                stat_work_role: "interaction",
                resolved_provider_id: "p1",
                resolved_key_id: "k1",
                model_name: "gpt-5.4",
                text: cleaned_text,
                cleaned_text,
                reasoning: "",
                tool_calls: &tool_calls,
                pending_rotation_active: false,
                usage: None,
                round_model_timing: &timing,
                save_success_logs_enabled: false,
                debug_request_id: None,
                messages: &[],
                tools: &[],
                turn_tool_trace: &[],
                resolved_decision: Some(&TurnStepDecision::ExecuteToolCalls),
                failover_target: None,
            };
            let plan = s5_stream_step_output_adjudicator()
                .run(
                    &out_ctx,
                    StreamStepOutputRequest {
                        step_index: 1,
                        call_latency_ms: 42,
                        now_epoch_ms: 1_760_000_000_000,
                        pending_rotation_active: false,
                        is_user_facing_holder,
                    },
                )
                .expect("output plan");
            let PostDecisionOutputActionPlan::ExecuteToolCalls {
                append_explicit_chat_text,
                ..
            } = plan.action
            else {
                assert!(false, "expected ExecuteToolCalls");
                return None;
            };
            append_explicit_chat_text
        };

        assert_eq!(run_case(true, "Build ", "turn.end"), None);
        assert_eq!(run_case(true, "Build ", "task.close"), None);
        assert_eq!(run_case(true, "Build ", "read_file").as_deref(), Some("Build "));
        assert_eq!(run_case(false, "Build ", "read_file"), None);
    }

    #[test]
    fn stream_tool_step_chat_policy_table_covers_all_8_combinations() {
        for user_facing in [false, true] {
            for nonempty in [false, true] {
                for terminal_exit in [false, true] {
                    let policy = evaluate_stream_tool_step_chat_policy(
                        user_facing,
                        nonempty,
                        terminal_exit,
                    );
                    let expected = if user_facing && nonempty && !terminal_exit {
                        StreamToolStepChatPolicy::AppendPreamble
                    } else {
                        StreamToolStepChatPolicy::SuppressPreamble
                    };
                    assert_eq!(
                        policy, expected,
                        "mismatch for ({user_facing}, {nonempty}, {terminal_exit})"
                    );
                }
            }
        }
    }
}
