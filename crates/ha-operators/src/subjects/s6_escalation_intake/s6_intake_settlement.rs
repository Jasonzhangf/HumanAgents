// @chip:circuit-pure
//! S6 Intake Settlement & Session Slash Command Planning (`S6_INTAKE_SETTLEMENT`, `S6_SESSION_SLASH_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits.
//!
//! Covers the second half of the S6 chat intake pipeline:
//! - `S6SessionSlashPlan`: `ValidateSessionSlashPreconditions -> BuildSessionSlashMutationPlan`
//!   -> `AdmittedSessionSlashPlan`
//! - `S6IntakeSettlement`: `AuthorizeIntakeSettlement -> BuildIntakeSettlementPlan`
//!   -> `AdmittedIntakeSettlement`
//! - Pure intake prompt assembly, context-reference folding, fake-provider classification,
//!   1-round JSON repair trigger table, and timeout backoff calculation.

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use std::sync::Arc;
use crate::context_op::layers::{INTAKE_CHARS, INTAKE_RECENT, INTAKE_TASKS};
use crate::escalation_op::HUMAN_APPROVAL_BRIEF_FIELDS_TABLE;
use crate::fsm::lookup_scope_visibility;
use crate::intake_op::{
    allow_project_route, authorize_intake, can_steer, chat_agent, derive_auto_project_name,
    parse_route_task_action, ExplicitIntakeDecision, IntakeFailure, IntakeParseResult,
    RouteTaskActionMode,
};
use crate::task_ops::TaskCreateInput;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    agent_key_for_project, default_implicit_agent_for_project, display_name_for_agent_key,
    lookup_chat_session_role_policy_by_key, project_id_from_agent_key, CanonicalAgentKey,
    ChatSessionRolePolicyMode, ChatSlashCommandKind, ConsoleAgentRole, ImageAttachment,
    JournalEntry, KernelError, TaskSnapshot, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

// ---------------------------------------------------------------------------
// 1. S6SessionSlashPlan:
//    ValidateSessionSlashPreconditions -> BuildSessionSlashMutationPlan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashPlanDisposition {
    RejectBusyCompact,
    NoopEmptyCompact,
    ExecuteCompact,
    ExecuteClear,
    ExecuteNewSession,
    CreateNewSession,
    CreateSubSession,
    RejectUnsupportedSide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SessionSlashPlanRule {
    kind: ChatSlashCommandKind,
    role_mode: Option<ChatSessionRolePolicyMode>,
    agent_is_busy: Option<bool>,
    has_effective_entries: Option<bool>,
    disposition: SlashPlanDisposition,
}

// @table:decisions module=s6_intake_settlement object=SessionSlashPlan
const SESSION_SLASH_PLAN_TABLE: &[SessionSlashPlanRule] = &[
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Compact,
        role_mode: None,
        agent_is_busy: Some(true),
        has_effective_entries: None,
        disposition: SlashPlanDisposition::RejectBusyCompact,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Compact,
        role_mode: None,
        agent_is_busy: Some(false),
        has_effective_entries: Some(false),
        disposition: SlashPlanDisposition::NoopEmptyCompact,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Compact,
        role_mode: None,
        agent_is_busy: Some(false),
        has_effective_entries: Some(true),
        disposition: SlashPlanDisposition::ExecuteCompact,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Clear,
        role_mode: None,
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::ExecuteClear,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::New,
        role_mode: Some(ChatSessionRolePolicyMode::SingleMainWithSubs),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::ExecuteNewSession,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::New,
        role_mode: Some(ChatSessionRolePolicyMode::MultiSession),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::CreateNewSession,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::New,
        role_mode: Some(ChatSessionRolePolicyMode::LegacySingle),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::ExecuteNewSession,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::New,
        role_mode: Some(ChatSessionRolePolicyMode::SingleActive),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::CreateNewSession,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Side,
        role_mode: Some(ChatSessionRolePolicyMode::SingleMainWithSubs),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::CreateSubSession,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Side,
        role_mode: Some(ChatSessionRolePolicyMode::MultiSession),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::RejectUnsupportedSide,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Side,
        role_mode: Some(ChatSessionRolePolicyMode::LegacySingle),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::RejectUnsupportedSide,
    },
    SessionSlashPlanRule {
        kind: ChatSlashCommandKind::Side,
        role_mode: Some(ChatSessionRolePolicyMode::SingleActive),
        agent_is_busy: None,
        has_effective_entries: None,
        disposition: SlashPlanDisposition::RejectUnsupportedSide,
    },
];

/// Read-only context supplied to `S6SessionSlashPlan`.
pub struct SessionSlashContext<'a> {
    pub chat_history: &'a [JournalEntry],
    pub all_tasks: &'a [TaskSnapshot],
    pub shared_main_tasks: &'a [(String, Option<String>)],
    pub agent_is_busy: bool,
}

/// Compact hot-port request (`<= 96B`) entering `S6SessionSlashPlan`.
#[derive(Debug, Clone)]
pub struct SessionSlashPlanRequest {
    pub agent_key: String,
    pub kind: ChatSlashCommandKind,
    pub args: String,
    pub candidate_session_id: String,
}

#[derive(Debug, Clone)]
pub struct ValidatedSessionSlashBody {
    pub agent_key: String,
    pub args: String,
    pub candidate_session_id: String,
    pub disposition: SlashPlanDisposition,
}

/// Boxed intermediate port (`8B`) between `ValidateSessionSlashPreconditions` and `BuildSessionSlashMutationPlan`.
#[derive(Debug, Clone)]
pub struct ValidatedSessionSlash(pub Box<ValidatedSessionSlashBody>);

/// Per-task `turn.compacted` journal append specification produced by `/compact`.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedTaskCompactionWrite {
    pub task_id: String,
    pub entry_data: BTreeMap<String, Value>,
}

/// Planned host mutations emitted by `S6SessionSlashPlan`.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionSlashMutationKind {
    Noop,
    Compact {
        chat_entry_data: BTreeMap<String, Value>,
        shared_task_writes: Vec<SharedTaskCompactionWrite>,
        chat_broadcast: Value,
        task_broadcast: Value,
    },
    ResetSession {
        stop_reason: &'static str,
        shared_task_ids_to_archive: Vec<String>,
        chat_entry_kind: &'static str,
        chat_entry_data: BTreeMap<String, Value>,
        chat_broadcast: Value,
        task_broadcast: Value,
    },
    CreateSession {
        session_id: String,
        title: Option<String>,
        is_sub_session: bool,
        chat_entry_data: BTreeMap<String, Value>,
        chat_broadcast: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedSessionSlashPlanBody {
    pub mutation: SessionSlashMutationKind,
    pub response_json: Value,
}

/// Output port (`8B`) of `S6SessionSlashPlan`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedSessionSlashPlan(pub Box<AdmittedSessionSlashPlanBody>);

fn is_effective_non_boundary_chat_entry(entry: &JournalEntry) -> bool {
    entry.kind != "chat.session_new"
        && entry.data.get("isSessionBoundary").and_then(Value::as_bool) != Some(true)
}

fn validate_session_slash_preconditions(
    ctx: &SessionSlashContext<'_>,
    req: SessionSlashPlanRequest,
) -> Result<ValidatedSessionSlash, String> {
    let agent_key = req.agent_key.trim().to_string();
    mux::mux2_lazy(
        agent_key.is_empty(),
        (agent_key, req),
        |_| Err("agentKey must not be empty".to_string()),
        |(agent_key, req)| {
            let role_mode = lookup_chat_session_role_policy_by_key(&agent_key).mode;
            let has_effective = ctx
                .chat_history
                .iter()
                .any(is_effective_non_boundary_chat_entry);
            let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
            let rule = appsdk_table_engine::find_rule(SESSION_SLASH_PLAN_TABLE, |r| {
                r.kind == req.kind
                    && r.role_mode.is_none_or(|m| m == role_mode)
                    && m_opt(r.agent_is_busy, ctx.agent_is_busy)
                    && m_opt(r.has_effective_entries, has_effective)
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "SESSION_SLASH_PLAN_TABLE missing rule".to_string())?;
            let disposition = rule.disposition;
            mux::mux2_lazy(
                cmp::eq(disposition, SlashPlanDisposition::RejectBusyCompact),
                (agent_key, req, disposition),
                |_| {
                    Err(
                        "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。"
                            .to_string(),
                    )
                },
                |(agent_key, req, disposition)| {
                    mux::mux2_lazy(
                        cmp::eq(disposition, SlashPlanDisposition::RejectUnsupportedSide),
                        (agent_key, req, disposition),
                        |_| Err("当前角色保持唯一活跃会话（main），不支持 /side 旁路子会话；请直接在当前主会话继续，或用 /new 重置主会话。".to_string()),
                        |(agent_key, req, disposition)| {
                            Ok(ValidatedSessionSlash(Box::new(ValidatedSessionSlashBody {
                                agent_key,
                                args: req.args,
                                candidate_session_id: req.candidate_session_id,
                                disposition,
                            })))
                        },
                    )
                },
            )
        },
    )
}

fn build_session_slash_compact(
    ctx: &SessionSlashContext<'_>,
    v: ValidatedSessionSlashBody,
) -> AdmittedSessionSlashPlan {
    let effective: Vec<&JournalEntry> = ctx
        .chat_history
        .iter()
        .filter(|e| is_effective_non_boundary_chat_entry(e))
        .collect();
    let compacted_count = effective.len();
    let focus_note = v.args.trim().to_string();
    let transcript: Vec<String> = effective
        .iter()
        .map(|e| {
            let role = e.data.get("role").and_then(Value::as_str).unwrap_or("system");
            let text = e
                .data
                .get("content")
                .or_else(|| e.data.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let clipped: String = text.chars().take(1_200).collect();
            format!("[{role}] {clipped}")
        })
        .filter(|line| !line.trim().ends_with(']'))
        .collect();
    let focus_line = mux::mux2_owned(
        focus_note.is_empty(),
        String::new(),
        format!("\n压缩聚焦：{focus_note}"),
    );
    let recent_checkpoints: Vec<String> = ctx
        .all_tasks
        .iter()
        .filter(|t| t.agent_key.as_deref() == Some(v.agent_key.as_str()))
        .flat_map(|t| t.checkpoints.iter())
        .rev()
        .take(5)
        .map(|c| format!("- [{}] {} — {}", c.checkpoint_id, c.title, c.summary))
        .collect();
    let tail_excerpts: Vec<String> = transcript
        .iter()
        .rev()
        .take(8)
        .rev()
        .map(|s| format!("- {}", s.chars().take(240).collect::<String>()))
        .collect();
    let mut parts = vec![format!(
        "### 会话记忆本地压缩摘要（共合并 {compacted_count} 条记录）{focus_line}"
    )];
    logic::not(recent_checkpoints.is_empty())
        .then(|| {
            parts.push(format!(
                "#### 最近任务 Checkpoint\n{}",
                recent_checkpoints.join("\n")
            ));
        })
        .unwrap_or(());
    logic::not(tail_excerpts.is_empty())
        .then(|| {
            parts.push(format!("#### 最近会话摘要\n{}", tail_excerpts.join("\n")));
        })
        .unwrap_or(());
    let summary = parts.join("\n\n");

    let mut chat_entry_data = BTreeMap::new();
    chat_entry_data.insert("role".into(), Value::String("assistant".into()));
    chat_entry_data.insert("content".into(), Value::String(summary.clone()));
    chat_entry_data.insert("isCompactionSummary".into(), Value::Bool(true));
    chat_entry_data.insert("compactedCount".into(), Value::from(compacted_count as u64));
    logic::not(focus_note.is_empty())
        .then(|| {
            chat_entry_data.insert("focus".into(), Value::String(focus_note.clone()));
        })
        .unwrap_or(());

    let clipped_summary: String = summary.chars().take(240).collect();
    let shared_task_writes = ctx
        .shared_main_tasks
        .iter()
        .map(|(tid, ckpt_id)| {
            let mut fold_data = BTreeMap::new();
            fold_data.insert("manualCompact".into(), Value::Bool(true));
            fold_data.insert("summary".into(), Value::String(clipped_summary.clone()));
            ckpt_id
                .as_ref()
                .map(|cid| {
                    fold_data.insert("historyThroughId".into(), Value::String(cid.clone()));
                })
                .unwrap_or(());
            SharedTaskCompactionWrite {
                task_id: tid.clone(),
                entry_data: fold_data,
            }
        })
        .collect();

    let chat_broadcast = json!({
        "agentKey": v.agent_key,
        "isCompactionSummary": true,
        "compactedCount": compacted_count,
    });
    let task_broadcast = json!({ "agentKey": v.agent_key, "compacted": true });
    let response_json = json!({
        "ok": true,
        "decision": {
            "kind": "slash_command",
            "command": "compact",
            "compactedCount": compacted_count,
            "summary": summary,
            "message": format!("已压缩 {compacted_count} 条会话记录。"),
        }
    });
    AdmittedSessionSlashPlan(Box::new(AdmittedSessionSlashPlanBody {
        mutation: SessionSlashMutationKind::Compact {
            chat_entry_data,
            shared_task_writes,
            chat_broadcast,
            task_broadcast,
        },
        response_json,
    }))
}

fn build_session_slash_clear(
    ctx: &SessionSlashContext<'_>,
    v: ValidatedSessionSlashBody,
) -> AdmittedSessionSlashPlan {
    let shared_ids: Vec<String> = ctx
        .shared_main_tasks
        .iter()
        .map(|(tid, _)| tid.clone())
        .collect();
    let mut chat_entry_data = BTreeMap::new();
    chat_entry_data.insert("clearedBy".into(), Value::String("slash_clear".into()));
    AdmittedSessionSlashPlan(Box::new(AdmittedSessionSlashPlanBody {
        mutation: SessionSlashMutationKind::ResetSession {
            stop_reason: "slash-clear",
            shared_task_ids_to_archive: shared_ids,
            chat_entry_kind: "chat.clear",
            chat_entry_data,
            chat_broadcast: json!({ "agentKey": v.agent_key, "cleared": true }),
            task_broadcast: json!({ "agentKey": v.agent_key, "cleared": true }),
        },
        response_json: json!({
            "ok": true,
            "decision": {
                "kind": "slash_command",
                "command": "clear",
                "message": "已清空当前会话上下文。",
            }
        }),
    }))
}

fn build_session_slash_new_session(
    ctx: &SessionSlashContext<'_>,
    v: ValidatedSessionSlashBody,
) -> Result<AdmittedSessionSlashPlan, String> {
    let session_id = v.candidate_session_id.trim().to_string();
    mux::mux2_lazy(
        session_id.is_empty(),
        (session_id, v),
        |_| Err("candidateSessionId must not be empty".to_string()),
        |(session_id, v)| {
            let shared_ids: Vec<String> = ctx
                .shared_main_tasks
                .iter()
                .map(|(tid, _)| tid.clone())
                .collect();
            let title = v.args.trim().to_string();
            let content = mux::mux2_owned(
                title.is_empty(),
                format!("新会话已开启（{session_id}）"),
                format!("新会话已开启：{title}（{session_id}）"),
            );
            let mut chat_entry_data = BTreeMap::new();
            chat_entry_data.insert("role".into(), Value::String("system".into()));
            chat_entry_data.insert("isSessionBoundary".into(), Value::Bool(true));
            chat_entry_data.insert("sessionId".into(), Value::String(session_id.clone()));
            logic::not(title.is_empty())
                .then(|| {
                    chat_entry_data.insert("sessionTitle".into(), Value::String(title.clone()));
                })
                .unwrap_or(());
            chat_entry_data.insert("content".into(), Value::String(content.clone()));
            Ok(AdmittedSessionSlashPlan(Box::new(AdmittedSessionSlashPlanBody {
                mutation: SessionSlashMutationKind::ResetSession {
                    stop_reason: "slash-new-session",
                    shared_task_ids_to_archive: shared_ids,
                    chat_entry_kind: "chat.session_new",
                    chat_entry_data,
                    chat_broadcast: json!({
                        "agentKey": v.agent_key,
                        "sessionId": session_id,
                        "newSession": true,
                    }),
                    task_broadcast: json!({ "agentKey": v.agent_key, "newSession": true }),
                },
                response_json: json!({
                    "ok": true,
                    "decision": {
                        "kind": "slash_command",
                        "command": "new",
                        "sessionId": session_id,
                        "sessionTitle": (!title.is_empty()).then_some(title),
                        "message": content,
                    }
                }),
            })))
        },
    )
}

fn build_session_slash_create_session(
    v: ValidatedSessionSlashBody,
    is_sub_session: bool,
) -> Result<AdmittedSessionSlashPlan, String> {
    let session_id = v.candidate_session_id.trim().to_string();
    mux::mux2_lazy(
        session_id.is_empty(),
        (session_id, v),
        |_| Err("candidateSessionId must not be empty".to_string()),
        |(session_id, v)| {
            let title = v.args.trim().to_string();
            let kind_label = mux::mux2(is_sub_session, "子会话", "新会话");
            let content = mux::mux2_owned(
                title.is_empty(),
                format!("{kind_label}已开启（{session_id}）"),
                format!("{kind_label}已开启：{title}（{session_id}）"),
            );
            let command = mux::mux2(is_sub_session, "side", "new");
            let mut chat_entry_data = BTreeMap::new();
            chat_entry_data.insert("role".into(), Value::String("system".into()));
            chat_entry_data.insert("isSessionBoundary".into(), Value::Bool(true));
            chat_entry_data.insert("sessionId".into(), Value::String(session_id.clone()));
            chat_entry_data.insert("isSubSession".into(), Value::Bool(is_sub_session));
            logic::not(title.is_empty())
                .then(|| {
                    chat_entry_data.insert("sessionTitle".into(), Value::String(title.clone()));
                })
                .unwrap_or(());
            chat_entry_data.insert("content".into(), Value::String(content.clone()));
            Ok(AdmittedSessionSlashPlan(Box::new(AdmittedSessionSlashPlanBody {
                mutation: SessionSlashMutationKind::CreateSession {
                    session_id: session_id.clone(),
                    title: (!title.is_empty()).then_some(title.clone()),
                    is_sub_session,
                    chat_entry_data,
                    chat_broadcast: json!({
                        "agentKey": v.agent_key,
                        "sessionId": session_id,
                        "isSubSession": is_sub_session,
                        "newSession": true,
                    }),
                },
                response_json: json!({
                    "ok": true,
                    "sessionId": session_id,
                    "decision": {
                        "kind": "slash_command",
                        "command": command,
                        "sessionId": session_id,
                        "isSubSession": is_sub_session,
                        "sessionTitle": (!title.is_empty()).then_some(title),
                        "message": content,
                    }
                }),
            })))
        },
    )
}

fn build_session_slash_mutation_plan(
    ctx: &SessionSlashContext<'_>,
    validated: ValidatedSessionSlash,
) -> Result<AdmittedSessionSlashPlan, String> {
    let v = *validated.0;
    mux::mux2_lazy(
        cmp::eq(v.disposition, SlashPlanDisposition::RejectBusyCompact),
        v,
        |_| {
            Err(
                "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。"
                    .to_string(),
            )
        },
        |v| {
            mux::mux2_lazy(
                cmp::eq(v.disposition, SlashPlanDisposition::NoopEmptyCompact),
                v,
                |_| {
                    Ok(AdmittedSessionSlashPlan(Box::new(AdmittedSessionSlashPlanBody {
                        mutation: SessionSlashMutationKind::Noop,
                        response_json: json!({
                            "ok": true,
                            "decision": {
                                "kind": "slash_command",
                                "command": "compact",
                                "compactedCount": 0,
                                "message": "当前会话暂无可压缩的上下文。",
                            }
                        }),
                    })))
                },
                |v| {
                    mux::mux2_lazy(
                        cmp::eq(v.disposition, SlashPlanDisposition::ExecuteCompact),
                        v,
                        |v| Ok(build_session_slash_compact(ctx, v)),
                        |v| {
                            mux::mux2_lazy(
                                cmp::eq(v.disposition, SlashPlanDisposition::ExecuteClear),
                                v,
                                |v| Ok(build_session_slash_clear(ctx, v)),
                                |v| {
                                    mux::mux2_lazy(
                                        cmp::eq(
                                            v.disposition,
                                            SlashPlanDisposition::ExecuteNewSession,
                                        ),
                                        v,
                                        |v| build_session_slash_new_session(ctx, v),
                                        |v| {
                                            mux::mux2_lazy(
                                                cmp::eq(
                                                    v.disposition,
                                                    SlashPlanDisposition::CreateNewSession,
                                                ),
                                                v,
                                                |v| build_session_slash_create_session(v, false),
                                                |v| {
                                                    mux::mux2_lazy(
                                                        cmp::eq(
                                                            v.disposition,
                                                            SlashPlanDisposition::CreateSubSession,
                                                        ),
                                                        v,
                                                        |v| build_session_slash_create_session(v, true),
                                                        |_| {
                                                            Err(
                                                                "非 CEO 角色请直接使用 /new 开启新会话。"
                                                                    .to_string(),
                                                            )
                                                        },
                                                    )
                                                },
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    )
                },
            )
        },
    )
}

/// Pure S6 session slash command planner (one-shot Validate -> Build glue folded into a direct call).
pub fn plan_session_slash<'a>(
    ctx: &SessionSlashContext<'a>,
    req: SessionSlashPlanRequest,
) -> Result<AdmittedSessionSlashPlan, String> {
    let validated = validate_session_slash_preconditions(ctx, req)?;
    build_session_slash_mutation_plan(ctx, validated)
}

// ---------------------------------------------------------------------------
// 2. S6IntakeSettlement:
//    AuthorizeIntakeSettlement -> BuildIntakeSettlementPlan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntakeFakeClassifyRule {
    has_question_mark: bool,
    has_special_tag: Option<bool>,
    answer_directly: bool,
}

// @table:decisions module=s6_intake_settlement object=IntakeFakeClassify
const INTAKE_FAKE_CLASSIFY_TABLE: &[IntakeFakeClassifyRule] = &[
    IntakeFakeClassifyRule {
        has_question_mark: false,
        has_special_tag: None,
        answer_directly: false,
    },
    IntakeFakeClassifyRule {
        has_question_mark: true,
        has_special_tag: Some(true),
        answer_directly: false,
    },
    IntakeFakeClassifyRule {
        has_question_mark: true,
        has_special_tag: Some(false),
        answer_directly: true,
    },
];

fn decision_answer(dec: &ExplicitIntakeDecision) -> Option<&String> {
    let ExplicitIntakeDecision::Answer { answer } = dec else {
        return None;
    };
    Some(answer)
}

fn decision_route_project_id(dec: &ExplicitIntakeDecision) -> Option<&String> {
    let ExplicitIntakeDecision::RouteProject { project_id, .. } = dec else {
        return None;
    };
    Some(project_id)
}

fn decision_route_task<'a>(
    dec: &'a ExplicitIntakeDecision,
) -> Option<(&'a String, &'a String)> {
    let ExplicitIntakeDecision::RouteTask { task_id, action, .. } = dec else {
        return None;
    };
    Some((task_id, action))
}

fn decision_dispatch_title(dec: &ExplicitIntakeDecision) -> Option<&String> {
    let ExplicitIntakeDecision::Dispatch { title, .. } = dec else {
        return None;
    };
    Some(title)
}

fn decision_relay_args(dec: &ExplicitIntakeDecision) -> Option<&BTreeMap<String, Value>> {
    let ExplicitIntakeDecision::Relay { args } = dec else {
        return None;
    };
    Some(args)
}

fn decision_rejected(dec: &ExplicitIntakeDecision) -> Option<&IntakeFailure> {
    let ExplicitIntakeDecision::Rejected(reason) = dec else {
        return None;
    };
    Some(reason)
}

/// Cardinality of competing active steerable root tasks for deterministic intake routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTaskCardinality {
    Zero,
    Single,
    Multiple,
}

impl ActiveTaskCardinality {
    pub fn from_count(count: usize) -> Self {
        mux::mux2(
            cmp::eq(count, 0usize),
            Self::Zero,
            mux::mux2(cmp::eq(count, 1usize), Self::Single, Self::Multiple),
        )
    }
}

/// Pure verdict emitted by `DETERMINISTIC_INTAKE_FASTPATH_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeterministicIntakeFastPathDecision {
    RouteBoundRootTaskAmend,
    RouteBoundRootTaskSteer,
    DispatchIdleSession,
    FallbackLlmClassify,
}

/// Input facts for `evaluate_deterministic_intake_fastpath`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeterministicIntakeFastPathFacts {
    pub has_bound_steerable_task: bool,
    pub competing_active_root_tasks: usize,
    pub has_session_binding: bool,
    pub is_global_ceo_routing: bool,
    pub explicit_mode_is_steer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeterministicIntakeFastPathRule {
    has_bound_steerable_task: Option<bool>,
    competing_cardinality: Option<ActiveTaskCardinality>,
    has_session_binding: Option<bool>,
    is_global_ceo_routing: Option<bool>,
    explicit_mode_is_steer: Option<bool>,
    decision: DeterministicIntakeFastPathDecision,
}

/// Table-driven deterministic intake fast path (Q2, ADR §3.1):
/// - Explicit bound steerable root task routes directly (`amend` / `steer`) with 0 LLM calls.
/// - Idle session with 0 competing active root tasks dispatches directly with 0 LLM calls.
/// - Explicit `steer` mode on a session-bound single active root task steers directly with 0 LLM calls.
/// - Unbound default/classify turns with >=1 active root task (or global-CEO active routing) fall back to the LLM router so separate requirements can dispatch parallel tagged tasks.
// @table:decisions module=s6_intake_settlement object=DeterministicIntakeFastPath
const DETERMINISTIC_INTAKE_FASTPATH_TABLE: &[DeterministicIntakeFastPathRule] = &[
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(true),
        competing_cardinality: None,
        has_session_binding: None,
        is_global_ceo_routing: None,
        explicit_mode_is_steer: Some(true),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(true),
        competing_cardinality: None,
        has_session_binding: None,
        is_global_ceo_routing: None,
        explicit_mode_is_steer: Some(false),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Zero),
        has_session_binding: None,
        is_global_ceo_routing: None,
        explicit_mode_is_steer: None,
        decision: DeterministicIntakeFastPathDecision::DispatchIdleSession,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Single),
        has_session_binding: Some(true),
        is_global_ceo_routing: Some(false),
        explicit_mode_is_steer: Some(true),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Single),
        has_session_binding: Some(true),
        is_global_ceo_routing: Some(false),
        explicit_mode_is_steer: Some(false),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Single),
        has_session_binding: Some(true),
        is_global_ceo_routing: Some(true),
        explicit_mode_is_steer: Some(true),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Single),
        has_session_binding: Some(true),
        is_global_ceo_routing: Some(true),
        explicit_mode_is_steer: Some(false),
        decision: DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Single),
        has_session_binding: Some(false),
        is_global_ceo_routing: None,
        explicit_mode_is_steer: None,
        decision: DeterministicIntakeFastPathDecision::FallbackLlmClassify,
    },
    DeterministicIntakeFastPathRule {
        has_bound_steerable_task: Some(false),
        competing_cardinality: Some(ActiveTaskCardinality::Multiple),
        has_session_binding: None,
        is_global_ceo_routing: None,
        explicit_mode_is_steer: None,
        decision: DeterministicIntakeFastPathDecision::FallbackLlmClassify,
    },
];

/// Pure verdict emitted by `TAG_MENTION_FASTPATH_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagMentionFastPathDecision {
    NoMention,
    AmbiguousFallbackLlm,
    RouteTagSteer,
    RouteTagAmend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TagMentionFastPathRule {
    mention_cardinality: ActiveTaskCardinality,
    explicit_mode_is_steer: Option<bool>,
    decision: TagMentionFastPathDecision,
}

// @table:decisions module=s6_intake_settlement object=TagMentionFastPath
const TAG_MENTION_FASTPATH_TABLE: &[TagMentionFastPathRule] = &[
    TagMentionFastPathRule {
        mention_cardinality: ActiveTaskCardinality::Zero,
        explicit_mode_is_steer: None,
        decision: TagMentionFastPathDecision::NoMention,
    },
    TagMentionFastPathRule {
        mention_cardinality: ActiveTaskCardinality::Multiple,
        explicit_mode_is_steer: None,
        decision: TagMentionFastPathDecision::AmbiguousFallbackLlm,
    },
    TagMentionFastPathRule {
        mention_cardinality: ActiveTaskCardinality::Single,
        explicit_mode_is_steer: Some(true),
        decision: TagMentionFastPathDecision::RouteTagSteer,
    },
    TagMentionFastPathRule {
        mention_cardinality: ActiveTaskCardinality::Single,
        explicit_mode_is_steer: Some(false),
        decision: TagMentionFastPathDecision::RouteTagAmend,
    },
];

/// Evaluates whether `#tag` mentions route directly (`steer`/`amend`), defer to the LLM,
/// or fall through to standard fast-path evaluation.
pub fn evaluate_tag_mention_fastpath(
    mentioned_tag_count: usize,
    explicit_mode_is_steer: bool,
) -> TagMentionFastPathDecision {
    let cardinality = ActiveTaskCardinality::from_count(mentioned_tag_count);
    appsdk_table_engine::find_rule(TAG_MENTION_FASTPATH_TABLE, |r| {
        cmp::eq(r.mention_cardinality, cardinality)
            && r.explicit_mode_is_steer
                .is_none_or(|expected| cmp::eq(expected, explicit_mode_is_steer))
    })
    .expect("TAG_MENTION_FASTPATH_TABLE conflict")
    .expect("TAG_MENTION_FASTPATH_TABLE missing rule")
    .decision
}

/// Evaluates whether an inbound chat turn skips pre-turn LLM classification via the
/// deterministic fast path or falls back to the lightweight LLM intake router.
pub fn evaluate_deterministic_intake_fastpath(
    facts: DeterministicIntakeFastPathFacts,
) -> Result<DeterministicIntakeFastPathDecision, String> {
    let cardinality = ActiveTaskCardinality::from_count(facts.competing_active_root_tasks);
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(DETERMINISTIC_INTAKE_FASTPATH_TABLE, |r| {
        m_bool(r.has_bound_steerable_task, facts.has_bound_steerable_task)
            && r.competing_cardinality
                .is_none_or(|expected| cmp::eq(expected, cardinality))
            && m_bool(r.has_session_binding, facts.has_session_binding)
            && m_bool(r.is_global_ceo_routing, facts.is_global_ceo_routing)
            && m_bool(r.explicit_mode_is_steer, facts.explicit_mode_is_steer)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "DETERMINISTIC_INTAKE_FASTPATH_TABLE missing rule".to_string())?;
    Ok(rule.decision)
}

/// Pure table-driven fake-provider intake classification (`INTAKE_FAKE_CLASSIFY_TABLE`).
pub fn evaluate_fake_intake_parse_result(text: &str) -> IntakeParseResult {
    let has_q = text.contains(['?', '？']);
    let has_tag = text.contains("[retry]") || text.contains("[ask]");
    let answer_directly = appsdk_table_engine::find_rule(INTAKE_FAKE_CLASSIFY_TABLE, |r| {
        r.has_question_mark == has_q && r.has_special_tag.is_none_or(|v| v == has_tag)
    })
    .ok()
    .flatten()
    .is_some_and(|r| r.answer_directly);

    IntakeParseResult {
        decision: mux::mux2_owned(
            answer_directly,
            ExplicitIntakeDecision::Answer {
                answer: format!("已直接回答：{text}"),
            },
            ExplicitIntakeDecision::Dispatch {
                title: text.chars().take(60).collect(),
                directive: text.to_string(),
                target_agent_key: None,
            },
        ),
        session_title: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntakeRepairTriggerRule {
    is_invalid_decision: bool,
    is_unsteerable_route_task: Option<bool>,
    reason: Option<&'static str>,
}

// @table:decisions module=s6_intake_settlement object=IntakeRepairTrigger
const INTAKE_REPAIR_TRIGGER_TABLE: &[IntakeRepairTriggerRule] = &[
    IntakeRepairTriggerRule {
        is_invalid_decision: true,
        is_unsteerable_route_task: None,
        reason: Some("上一轮输出不符合 JSON 路由协议：不得输出自然语言前后缀、解释或 <tool_call>，必须仅输出唯一合法 JSON 决策对象。"),
    },
    IntakeRepairTriggerRule {
        is_invalid_decision: false,
        is_unsteerable_route_task: Some(true),
        reason: Some("上一轮 route_task 选择了不存在或 steerable=no（非当前入口拥有）的任务 ID。严禁转向隐式编排或子任务；若需变更进行中的 Swarm 需求或约束，请直接输出 `dispatch`（由显式入口或全局协调员立即接单并转达）或仅选择 `steerable=yes` 的本入口任务。"),
    },
    IntakeRepairTriggerRule {
        is_invalid_decision: false,
        is_unsteerable_route_task: Some(false),
        reason: None,
    },
];

/// Evaluates whether a raw intake parse result requires a 1-round JSON repair prompt.
pub fn evaluate_intake_repair_need(
    agent: Option<&CanonicalAgentKey>,
    parsed: &IntakeParseResult,
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
) -> Option<&'static str> {
    let is_invalid = cmp::eq(
        decision_rejected(&parsed.decision),
        Some(&IntakeFailure::InvalidDecision),
    );
    let is_unsteerable = decision_route_task(&parsed.decision)
        .and_then(|(task_id, _)| agent.map(|a| (task_id, a)))
        .is_some_and(|(task_id, a)| tasks.get(task_id).is_none_or(|t| !can_steer(a, t)));
    appsdk_table_engine::find_rule(INTAKE_REPAIR_TRIGGER_TABLE, |r| {
        r.is_invalid_decision == is_invalid
            && r.is_unsteerable_route_task.is_none_or(|v| v == is_unsteerable)
    })
    .ok()
    .flatten()
    .and_then(|r| r.reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntakeSettlementMetaRule {
    has_matched_task: bool,
    is_global_agent: Option<bool>,
    derive_auto_name: bool,
    rename_unlocked_project: bool,
}

// @table:decisions module=s6_intake_settlement object=IntakeSettlementRoute
const INTAKE_SETTLEMENT_META_TABLE: &[IntakeSettlementMetaRule] = &[
    IntakeSettlementMetaRule {
        has_matched_task: true,
        is_global_agent: None,
        derive_auto_name: false,
        rename_unlocked_project: false,
    },
    IntakeSettlementMetaRule {
        has_matched_task: false,
        is_global_agent: Some(true),
        derive_auto_name: true,
        rename_unlocked_project: false,
    },
    IntakeSettlementMetaRule {
        has_matched_task: false,
        is_global_agent: Some(false),
        derive_auto_name: true,
        rename_unlocked_project: true,
    },
];

/// Read-only context supplied to `S6IntakeSettlement`.
pub struct IntakeSettlementContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub project_cwds: &'a HashMap<String, String>,
    pub is_active_ceo_node: bool,
    pub is_fake_provider: bool,
}

#[derive(Debug, Clone)]
pub struct IntakeSettlementRequestBody {
    pub agent: CanonicalAgentKey,
    pub session_id: Option<String>,
    pub user_text: String,
    pub images: Vec<ImageAttachment>,
    pub chosen_provider: Option<String>,
    pub chosen_model: Option<String>,
    pub delivery_event_id: Option<String>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
    pub parsed: IntakeParseResult,
}

/// Compact hot-port request (`8B`) entering `S6IntakeSettlement`.
#[derive(Debug, Clone)]
pub struct IntakeSettlementRequest(pub Box<IntakeSettlementRequestBody>);

#[derive(Debug, Clone)]
pub struct AuthorizedIntakeSettlementBody {
    pub req: IntakeSettlementRequestBody,
    pub matched_task_id: Option<String>,
    pub target_project_cwd: Option<String>,
    pub own_project_cwd: Option<String>,
}

/// Boxed intermediate port (`8B`) emitted by `AuthorizeIntakeSettlement`.
#[derive(Debug, Clone)]
pub struct AuthorizedIntakeSettlement(pub Box<AuthorizedIntakeSettlementBody>);

/// Typed host side-effect action emitted by `S6IntakeSettlement`.
#[derive(Debug, Clone)]
pub enum IntakeSettlementAction {
    Answer {
        answer: String,
        auto_project_name: Option<String>,
    },
    RouteProject {
        target_project_id: String,
        target_explicit_agent: String,
        forwarded_user_chat: String,
        system_ack_chat: &'static str,
        task_input: TaskCreateInput,
    },
    RelayAskUser {
        task_input: TaskCreateInput,
        ask_user_args: BTreeMap<String, Value>,
    },
    DispatchLocal {
        task_input: TaskCreateInput,
    },
    AmendExistingTask {
        task_id: String,
        directive: String,
    },
    SteerExistingTask {
        task_id: String,
        directive: String,
    },
}

#[derive(Debug, Clone)]
pub struct AdmittedIntakeSettlementBody {
    pub eff_agent_key: String,
    pub own_project_id: String,
    pub user_chat_task_id: Option<String>,
    pub auto_project_name: Option<String>,
    pub rename_own_project_to: Option<String>,
    pub action: IntakeSettlementAction,
}

/// Output port (`8B`) emitted by `S6IntakeSettlement`.
#[derive(Debug, Clone)]
pub struct AdmittedIntakeSettlement(pub Box<AdmittedIntakeSettlementBody>);

/// Pure planner for direct `route_to_project_explicit` calls sharing the exact same cross-project
/// encapsulation contract as `S6IntakeSettlement`.
pub fn plan_cross_project_explicit_dispatch(
    eff_agent: &str,
    target_project_id: &str,
    target_project_cwd: Option<String>,
    directive: &str,
    images: Vec<ImageAttachment>,
    provider_id: Option<String>,
    model_override: Option<String>,
) -> Result<(String, String, &'static str, TaskCreateInput), KernelError> {
    let agent = chat_agent(eff_agent)?;
    allow_project_route(&agent, target_project_id, target_project_cwd.is_some())?;
    let target_explicit = agent_key_for_project(target_project_id, ConsoleAgentRole::Explicit);
    let caller_label = display_name_for_agent_key(&agent.canonical);
    let forwarded_user_chat = format!("[来自 {caller_label} 路由] {directive}");
    let task_input = TaskCreateInput {
        title: directive.chars().take(60).collect(),
        directive: directive.to_string(),
        project_id: Some(target_project_id.to_string()),
        creator_id: Some(agent.canonical.clone()),
        initial_owner: Some(target_explicit.clone()),
        agent_key: Some(target_explicit.clone()),
        workspace_cwd: target_project_cwd,
        provider_id,
        model_override,
        images,
        ..Default::default()
    };
    Ok((
        target_explicit,
        forwarded_user_chat,
        "已交给目标项目的显式助手处理。",
        task_input,
    ))
}

fn authorize_intake_settlement(
    ctx: &IntakeSettlementContext<'_>,
    req_box: IntakeSettlementRequest,
) -> Result<AuthorizedIntakeSettlement, String> {
    let req = *req_box.0;
    let matched_task = decision_route_task(&req.parsed.decision)
        .and_then(|(task_id, _)| ctx.tasks.get(task_id));
    let target_project_cwd = decision_route_project_id(&req.parsed.decision)
        .and_then(|project_id| ctx.project_cwds.get(project_id).cloned());
    authorize_intake(
        &req.agent,
        &req.parsed.decision,
        matched_task.map(|v| v.as_ref()),
        target_project_cwd.is_some(),
        ctx.is_active_ceo_node,
    )
    .map_err(|e| KernelError::from(e).to_string())?;

    let own_project_cwd = ctx.project_cwds.get(&req.agent.project_id).cloned();
    let matched_task_id = matched_task.map(|t| t.task_id.clone());

    Ok(AuthorizedIntakeSettlement(Box::new(
        AuthorizedIntakeSettlementBody {
            req,
            matched_task_id,
            target_project_cwd,
            own_project_cwd,
        },
    )))
}

fn dispatch_intake_action(
    req: IntakeSettlementRequestBody,
    target_project_cwd: Option<String>,
    own_project_cwd: Option<String>,
    eff_agent_key: &str,
    own_project_id: &str,
    auto_project_name: &Option<String>,
) -> Result<IntakeSettlementAction, String> {
    let is_answer = decision_answer(&req.parsed.decision).is_some();
    let is_route_project = decision_route_project_id(&req.parsed.decision).is_some();
    let is_relay = decision_relay_args(&req.parsed.decision).is_some();
    let is_dispatch = decision_dispatch_title(&req.parsed.decision).is_some();
    let is_route_task = decision_route_task(&req.parsed.decision).is_some();
    let is_rejected = decision_rejected(&req.parsed.decision).is_some();
    mux::mux2_lazy(
        is_answer,
        req,
        |req| {
            let answer = decision_answer(&req.parsed.decision)
                .cloned()
                .unwrap_or_default();
            Ok(IntakeSettlementAction::Answer {
                answer,
                auto_project_name: auto_project_name.clone(),
            })
        },
        |req| {
            mux::mux2_lazy(
                is_route_project,
                req,
                |req| {
                    let project_id = decision_route_project_id(&req.parsed.decision)
                        .cloned()
                        .unwrap_or_default();
                    let (target_explicit, forwarded_user_chat, system_ack_chat, mut task_input) =
                        plan_cross_project_explicit_dispatch(
                            eff_agent_key,
                            &project_id,
                            target_project_cwd.clone(),
                            &req.user_text,
                            req.images,
                            req.chosen_provider,
                            req.chosen_model,
                        )
                        .map_err(|e| e.to_string())?;
                    task_input.interactive_mode = req.interactive_mode;
                    Ok(IntakeSettlementAction::RouteProject {
                        target_project_id: project_id,
                        target_explicit_agent: target_explicit,
                        forwarded_user_chat,
                        system_ack_chat,
                        task_input,
                    })
                },
                |req| {
                    mux::mux2_lazy(
                        is_relay,
                        req,
                        |req| {
                            let args = decision_relay_args(&req.parsed.decision)
                                .cloned()
                                .unwrap_or_default();
                            let task_input = TaskCreateInput {
                                title: req.user_text.chars().take(60).collect(),
                                directive: req.user_text,
                                project_id: Some(own_project_id.to_string()),
                                agent_key: Some(eff_agent_key.to_string()),
                                session_id: req.session_id.clone(),
                                initial_owner: Some(eff_agent_key.to_string()),
                                provider_id: req.chosen_provider,
                                model_override: req.chosen_model,
                                images: req.images,
                                interactive_mode: req.interactive_mode,
                                ..Default::default()
                            };
                            Ok(IntakeSettlementAction::RelayAskUser {
                                task_input,
                                ask_user_args: args,
                            })
                        },
                        |req| {
                            mux::mux2_lazy(
                                is_dispatch,
                                req,
                                |req| {
                                    let title = decision_dispatch_title(&req.parsed.decision)
                                        .cloned()
                                        .unwrap_or_default();
                                    let task_input = TaskCreateInput {
                                        title,
                                        directive: req.user_text,
                                        workspace_cwd: own_project_cwd.clone(),
                                        project_id: Some(own_project_id.to_string()),
                                        creator_id: Some("user".to_string()),
                                        initial_owner: Some(eff_agent_key.to_string()),
                                        agent_key: Some(eff_agent_key.to_string()),
                                        session_id: req.session_id.clone(),
                                        provider_id: req.chosen_provider,
                                        model_override: req.chosen_model,
                                        images: req.images,
                                        delivery_event_id: req.delivery_event_id,
                                        interactive_mode: req.interactive_mode,
                                        ..Default::default()
                                    };
                                    Ok(IntakeSettlementAction::DispatchLocal { task_input })
                                },
                                |req| {
                                    mux::mux2_lazy(
                                        is_route_task,
                                        req,
                                        |req| {
                                            let (task_id, action) = decision_route_task(&req.parsed.decision)
                                                .map(|(task_id, action)| {
                                                    (task_id.clone(), action.clone())
                                                })
                                                .unwrap_or_default();
                                            let mode = parse_route_task_action(&action);
                                            mux::mux2_lazy(
                                                mode.is_none(),
                                                (mode, req.user_text, task_id),
                                                |_| {
                                                    Err(KernelError::from(
                                                        IntakeFailure::InvalidDecision,
                                                    )
                                                    .to_string())
                                                },
                                                |(mode, user_text, task_id)| {
                                                    Ok(mux::mux2_owned(
                                                        cmp::eq(
                                                            mode,
                                                            Some(RouteTaskActionMode::Amend),
                                                        ),
                                                        IntakeSettlementAction::AmendExistingTask {
                                                            task_id: task_id.clone(),
                                                            directive: user_text.clone(),
                                                        },
                                                        IntakeSettlementAction::SteerExistingTask {
                                                            task_id,
                                                            directive: user_text,
                                                        },
                                                    ))
                                                },
                                            )
                                        },
                                        |req| {
                                            mux::mux2_lazy(
                                                is_rejected,
                                                &req.parsed.decision,
                                                |dec| {
                                                    let reason = decision_rejected(dec)
                                                        .copied()
                                                        .unwrap_or(IntakeFailure::InvalidDecision);
                                                    Err(KernelError::from(reason).to_string())
                                                },
                                                |_| {
                                                    Err(KernelError::from(
                                                        IntakeFailure::InvalidDecision,
                                                    )
                                                    .to_string())
                                                },
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    )
                },
            )
        },
    )
}

fn build_intake_settlement_plan(
    _ctx: &IntakeSettlementContext<'_>,
    auth_box: AuthorizedIntakeSettlement,
) -> Result<AdmittedIntakeSettlement, String> {
    let auth = *auth_box.0;
    let req = auth.req;
    let has_matched_task = auth.matched_task_id.is_some();
    let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);

    let meta_rule = appsdk_table_engine::find_rule(INTAKE_SETTLEMENT_META_TABLE, |r| {
        r.has_matched_task == has_matched_task && m_opt(r.is_global_agent, req.agent.is_global)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "INTAKE_SETTLEMENT_META_TABLE missing rule".to_string())?;

    let is_pending_dispatch_title = decision_dispatch_title(&req.parsed.decision)
        .is_some_and(|title| cmp::eq(title.as_str(), ha_types::PENDING_REQUIREMENT_TITLE));
    let effective_title_source = mux::mux2(
        logic::and(
            req.parsed.session_title.is_none(),
            is_pending_dispatch_title,
        ),
        "",
        req.user_text.as_str(),
    );
    let auto_project_name = meta_rule.derive_auto_name.then(|| {
        derive_auto_project_name(
            req.parsed.session_title.as_deref(),
            None,
            effective_title_source,
        )
    }).flatten();
    let rename_own_project_to = meta_rule
        .rename_unlocked_project
        .then(|| auto_project_name.clone())
        .flatten();

    let eff_agent_key = req.agent.canonical.clone();
    let own_project_id = req.agent.project_id.clone();

    let action = dispatch_intake_action(
        req,
        auth.target_project_cwd,
        auth.own_project_cwd,
        &eff_agent_key,
        &own_project_id,
        &auto_project_name,
    )?;
    let user_chat_task_id = auth.matched_task_id;

    Ok(AdmittedIntakeSettlement(Box::new(
        AdmittedIntakeSettlementBody {
            eff_agent_key,
            own_project_id,
            user_chat_task_id,
            auto_project_name,
            rename_own_project_to,
            action,
        },
    )))
}

pub const CHIP_CHAIN_S6_INTAKE_SETTLEMENT: ChipChainSpec<2> = ChipChainSpec::new(
    "S6IntakeSettlement",
    "intake_settlement_request",
    "admitted_intake_settlement",
    [
        ChipStepSpec::new("AuthorizeIntakeSettlement", "intake_settlement_request", "authorized_intake_settlement", Effect::Pure),
        ChipStepSpec::new("BuildIntakeSettlementPlan", "authorized_intake_settlement", "admitted_intake_settlement", Effect::Pure),
    ],
);

/// Compile-time wired S6 intake classification settlement chip (`S6IntakeSettlement`).

pub fn s6_intake_settlement<'a>(
) -> impl CompositeChip<IntakeSettlementContext<'a>, IntakeSettlementRequest, AdmittedIntakeSettlement> + 'a {
    Chain2::new(
        &CHIP_CHAIN_S6_INTAKE_SETTLEMENT,
        authorize_intake_settlement,
        build_intake_settlement_plan,
    )
}

// ---------------------------------------------------------------------------
// 3. Pure Intake Prompt, Context-Reference & Timeout Backoff Operators
// ---------------------------------------------------------------------------

/// Compact workspace project descriptor passed into `build_intake_context_reference_pure`.
#[derive(Debug, Clone, Copy)]
pub struct IntakeWorkspaceProjectFact<'a> {
    pub workspace_name: &'a str,
    pub project_id: &'a str,
    pub project_name: &'a str,
    pub cwd: &'a str,
    pub machine_id: Option<&'a str>,
}

/// Pure timeout step expansion for consecutive first-response timeouts during intake classification.
pub fn effective_intake_first_response_timeout_ms(
    base_timeout_ms: u64,
    timeout_streak: usize,
) -> u64 {
    let no_backoff = logic::or(
        cmp::eq(base_timeout_ms, 0),
        cmp::eq(timeout_streak, 0usize),
    );
    mux::mux2_lazy(
        no_backoff,
        base_timeout_ms,
        |base| base,
        |base| {
            let step = (base / 2).max(1);
            let max_cap = base.saturating_mul(2).min(180_000).max(base);
            base.saturating_add(step.saturating_mul(timeout_streak as u64))
                .min(max_cap)
        },
    )
}

/// Pure Two-Tier Intake Router system prompt builder scoped by `lookup_scope_visibility`.
pub fn build_intake_system_prompt(agent_key: &str) -> String {
    let vis = lookup_scope_visibility(ConsoleAgentRole::from_agent_key(agent_key));
    let own_proj = project_id_from_agent_key(agent_key);
    let global_implicit = default_implicit_agent_for_project(DEFAULT_GLOBAL_PROJECT_ID);
    let role_routing_rule = mux::mux2_owned(
        vis.can_route_cross_project,
        format!(
            "- CEO ROUTING DISCIPLINE: You are the Global Control Center Node CEO (`{DEFAULT_CEO_AGENT_KEY}`, a central coordination hub, NOT a concrete code project). Your job is to route project-scoped work to that project's Explicit Agent via `route_project`, NOT to execute project work on `{global_implicit}`. Check Available Projects, Recent Conversation, and Historical Tasks (especially their `projectId`). If the user's request targets, continues, reviews, commits, or follows up on work belonging to ANY registered project -> return {{\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}. Only use `dispatch` (which runs on `{global_implicit}`) for genuinely global or multi-project coordination that does not belong to a single registered project."
        ),
        format!(
            "- PROJECT EXPLICIT ISOLATION: You are strictly scoped to project '{own_proj}'. NEVER emit `route_project` or redirect user requests to any other project; ALWAYS handle or dispatch strictly within your own project."
        ),
    );
    let approval_fields = HUMAN_APPROVAL_BRIEF_FIELDS_TABLE
        .iter()
        .map(|spec| format!(r#""{}":"...""#, spec.arg_key))
        .collect::<Vec<_>>()
        .join(",");

    format!(
        "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Output ONLY a single valid raw JSON object (no surrounding prose, no markdown fences, NEVER emit <tool_call>). ALWAYS include \"sessionTitle\": \"<4-14字简短中文会话/项目名>\" summarizing the current conversation/checkpoint topic.\n\
         FIRST STEP — SUPPLEMENT/AMENDMENT VS NEW REQUIREMENT (NOT ALWAYS NEW): Before creating a new task, inspect every active `steerable=yes` task owned by THIS agent. Do NOT treat every user message as a brand-new requirement.\n\
         - SAME TASK SUPPLEMENT / CHANGE (`action=\"amend\"`): If an active `steerable=yes` task on THIS agent exists and the user adds details, constraints, edge cases, follow-up modifications, or scope adjustments to that SAME goal (keeping it ONE task without aborting running work), emit {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"amend\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}.\n\
         - URGENT REDIRECT / ABORT-AND-STEER (`action=\"steer\"`): Only when the user explicitly asks to urgently cancel, halt, or replace the running execution path of a specific `steerable=yes` task, emit {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}.\n\
         - MID-FLIGHT SAFETY: NEVER emit `route_task` with a `steerable=no` taskId (such as internal implicit orchestrator, `worker`, `planner`, or `reviewer`). If the active task is `steerable=no` or no matching `steerable=yes` task exists, emit `dispatch` to THIS agent so Explicit/CEO immediately handles and propagates the update.\n\
         {role_routing_rule}\n\
         - Only when the message is a genuinely separate, unrelated new requirement (or no matching `steerable=yes` task exists) -> {{\"kind\":\"dispatch\",\"title\":\"<8-24字纯文本语义需求标题，总结真实意图，严禁直接截断原文或保留Markdown标题符号>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
         - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\",\"sessionTitle\":\"...\"}}\n\
         - Only when human input is required, explicitly request ask.user: {{\"kind\":\"relay\",\"ask.user\":{{\"question\":\"...\",\"options\":[\"...\",\"...\"],{approval_fields}}},\"sessionTitle\":\"...\"}}. Fill every field yourself with 2-4 actionable options."
    )
}

/// Pure `<intake-context-reference>` builder enforcing project isolation, session boundaries,
/// cutoff timestamps, and `steerable=yes|no` ownership tags without any runtime IO.
pub fn build_intake_context_reference_pure(
    agent_key: &str,
    workspace_projects: &[IntakeWorkspaceProjectFact<'_>],
    chat_entries: &[JournalEntry],
    tasks: &[TaskSnapshot],
    cutoff_ts: Option<&str>,
    session_boundary_ts: Option<&str>,
) -> String {
    let vis = lookup_scope_visibility(ConsoleAgentRole::from_agent_key(agent_key));
    let own_proj = project_id_from_agent_key(agent_key);

    let proj_lines: Vec<String> = workspace_projects
        .iter()
        .filter(|p| vis.can_see_foreign_projects || p.project_id == own_proj)
        .map(|p| {
            let machine_tag = p
                .machine_id
                .filter(|m| !m.trim().is_empty())
                .map(|m| format!(" machine={m}"))
                .unwrap_or_default();
            format!(
                "- workspace={} projectId={} name={} cwd={}{}",
                p.workspace_name, p.project_id, p.project_name, p.cwd, machine_tag
            )
        })
        .collect();

    let recent_chat_lines: Vec<String> = chat_entries
        .iter()
        .filter(|e| is_effective_non_boundary_chat_entry(e))
        .rev()
        .take(INTAKE_RECENT)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter_map(|e| {
            let role = e.data.get("role").and_then(Value::as_str).unwrap_or("user");
            let text = e
                .data
                .get("content")
                .or_else(|| e.data.get("text"))
                .and_then(Value::as_str)?
                .trim();
            let clipped: String = text.chars().take(INTAKE_CHARS).collect();
            let tid = e
                .data
                .get("taskId")
                .and_then(Value::as_str)
                .map(|id| format!(" taskId={id}"))
                .unwrap_or_default();
            logic::not(text.is_empty()).then(|| format!("> - [{role}{tid}] {clipped}"))
        })
        .collect();

    let cutoff_dt = cutoff_ts.and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok());
    let boundary_dt =
        session_boundary_ts.and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok());

    let filtered_tasks = tasks.iter().filter(|snap| {
        let cutoff_verdict = cutoff_ts.map(|c_ts| {
            cutoff_dt
                .and_then(|c_dt| {
                    chrono::DateTime::parse_from_rfc3339(&snap.created_at)
                        .ok()
                        .map(|t_dt| t_dt < c_dt)
                })
                .unwrap_or_else(|| snap.created_at.as_str() < c_ts)
        });
        let boundary_verdict = session_boundary_ts.map(|b_ts| {
            boundary_dt
                .and_then(|b_dt| {
                    chrono::DateTime::parse_from_rfc3339(&snap.updated_at)
                        .ok()
                        .map(|t_dt| t_dt >= b_dt)
                })
                .unwrap_or_else(|| snap.updated_at.as_str() >= b_ts)
        });
        cutoff_verdict.or(boundary_verdict).unwrap_or(true)
    });

    let parsed_agent = chat_agent(agent_key).ok();
    let task_lines: Vec<String> = filtered_tasks
        .take(INTAKE_TASKS)
        .enumerate()
        .map(|(idx, snap)| {
            let ts = snap
                .updated_at
                .get(..16)
                .map(|prefix| prefix.replace('T', " "))
                .unwrap_or_else(|| snap.updated_at.clone());
            let weight = mux::mux2(
                cmp::eq(idx, 0usize),
                "最近·高权重",
                mux::mux2(
                    idx <= 2,
                    "较近·中权重",
                    "更早·低权重",
                ),
            );
            let t_proj = snap
                .project_id
                .as_deref()
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
            let owner = snap.agent_key.as_deref().unwrap_or("-");
            let steerable = mux::mux2(
                parsed_agent
                    .as_ref()
                    .is_some_and(|a| can_steer(a, snap)),
                "yes",
                "no",
            );
            format!(
                "> - [{} | {} | projectId={} | owner={} | steerable={} | {} | {:?}] {}",
                weight, ts, t_proj, owner, steerable, snap.task_id, snap.status, snap.title
            )
        })
        .collect();

    let projects_block = mux::mux2_owned(
        proj_lines.is_empty(),
        "(none)".to_string(),
        proj_lines.join("\n"),
    );
    let recent_chat_block = mux::mux2_owned(
        recent_chat_lines.is_empty(),
        "(none)".to_string(),
        recent_chat_lines.join("\n"),
    );
    let tasks_block = mux::mux2_owned(
        task_lines.is_empty(),
        "(none)".to_string(),
        task_lines.join("\n"),
    );
    format!(
        "<intake-context-reference>\nAvailable Projects:\n{projects_block}\n\nRecent Conversation (for resolving references like \"刚才的任务\" / \"继续\"):\n{recent_chat_block}\n\nHistorical Tasks (Reference Only, sorted newest first):\n{tasks_block}\n</intake-context-reference>"
    )
}

#[cfg(test)]
mod deterministic_intake_tests {
    use super::*;

    #[test]
    fn fastpath_table_is_disjoint_and_exhaustive_across_all_input_combinations() {
        for has_bound_steerable_task in [false, true] {
            for competing_active_root_tasks in [0usize, 1, 2, 5] {
                for has_session_binding in [false, true] {
                    for is_global_ceo_routing in [false, true] {
                        for explicit_mode_is_steer in [false, true] {
                            let res = evaluate_deterministic_intake_fastpath(
                                DeterministicIntakeFastPathFacts {
                                    has_bound_steerable_task,
                                    competing_active_root_tasks,
                                    has_session_binding,
                                    is_global_ceo_routing,
                                    explicit_mode_is_steer,
                                },
                            );
                            assert!(
                                res.is_ok(),
                                "unexpected table conflict/miss for bound={has_bound_steerable_task} count={competing_active_root_tasks} sess={has_session_binding} ceo={is_global_ceo_routing} steer={explicit_mode_is_steer}: {res:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn bound_active_root_task_and_idle_session_route_without_llm_while_multi_task_falls_back() {
        // Explicit bound task routes directly even with competing tasks.
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: true,
                competing_active_root_tasks: 3,
                has_session_binding: true,
                is_global_ceo_routing: true,
                explicit_mode_is_steer: false,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend
        );
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: true,
                competing_active_root_tasks: 2,
                has_session_binding: false,
                is_global_ceo_routing: false,
                explicit_mode_is_steer: true,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer
        );
        // Idle fresh session dispatches directly with 0 competing active tasks.
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: false,
                competing_active_root_tasks: 0,
                has_session_binding: true,
                is_global_ceo_routing: false,
                explicit_mode_is_steer: false,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::DispatchIdleSession
        );
        // Single active session-bound root task always routes deterministically to the single
        // coordinator (no sibling root splitting in main).
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: false,
                competing_active_root_tasks: 1,
                has_session_binding: true,
                is_global_ceo_routing: false,
                explicit_mode_is_steer: false,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend
        );
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: false,
                competing_active_root_tasks: 1,
                has_session_binding: true,
                is_global_ceo_routing: false,
                explicit_mode_is_steer: true,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer
        );
        // Genuine cross-task ambiguity across multiple legacy active tasks falls back to LLM.
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: false,
                competing_active_root_tasks: 2,
                has_session_binding: true,
                is_global_ceo_routing: false,
                explicit_mode_is_steer: false,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::FallbackLlmClassify
        );
        // Global CEO single active session-bound root also routes deterministically.
        assert_eq!(
            evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
                has_bound_steerable_task: false,
                competing_active_root_tasks: 1,
                has_session_binding: true,
                is_global_ceo_routing: true,
                explicit_mode_is_steer: false,
            })
            .unwrap(),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend
        );
    }

    #[test]
    fn utf8_multibyte_timestamps_in_intake_and_telemetry_never_panic() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-utf8-ts",
            "title": "验证多字节时间戳切片安全",
            "directive": "Verify UTF-8 safe timestamp formatting",
            "projectId": "demo",
            "agentKey": "demo:explicit",
            "currentOwner": "demo:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026年12月29日12:00",
            "updatedAt": "2026年12月29日12:00"
        }))
        .expect("deserialize snapshot");
        let rendered =
            build_intake_context_reference_pure("demo:explicit", &[], &[], &[snap], None, None);
        assert!(rendered.contains("task-utf8-ts"));

        let tail = crate::context_op::telemetry::build_turn_telemetry_tail_message(
            &crate::context_op::telemetry::TurnTelemetrySnapshot {
                turn_count: 1,
                step_index: 2,
                tool_calls_used: 3,
                turn_elapsed_secs: 45,
                active_subagents: 0,
                role_class: crate::context_op::telemetry::TelemetryRoleClass::UserFacing,
                role_label: "explicit",
                now_iso: "2026-12-29 下午1秒23",
            },
        );
        assert!(tail.content.contains("<turn-telemetry>"));
    }

    #[test]
    fn tag_mention_fastpath_covers_all_four_outcomes_and_cardinality_buckets() {
        assert_eq!(
            evaluate_tag_mention_fastpath(0, false),
            TagMentionFastPathDecision::NoMention
        );
        assert_eq!(
            evaluate_tag_mention_fastpath(0, true),
            TagMentionFastPathDecision::NoMention
        );
        assert_eq!(
            evaluate_tag_mention_fastpath(1, false),
            TagMentionFastPathDecision::RouteTagAmend
        );
        assert_eq!(
            evaluate_tag_mention_fastpath(1, true),
            TagMentionFastPathDecision::RouteTagSteer
        );
        assert_eq!(
            evaluate_tag_mention_fastpath(2, false),
            TagMentionFastPathDecision::AmbiguousFallbackLlm
        );
        assert_eq!(
            evaluate_tag_mention_fastpath(5, true),
            TagMentionFastPathDecision::AmbiguousFallbackLlm
        );
    }
}

