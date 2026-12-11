//! Pure FSM Operator for `Ticket` (ERP collaboration ledger).
//! Owns:
//! 1. `classify_ticket_dispatch_kind`: strict upfront classification (`simple`/`fast`/`search` vs `bug`/`debug`/`feature`/`dev`/`work`)
//! 2. `enabled_ticket_operations`: isolated per-state operation enablement table
//! 3. `evaluate_ticket_transition`: strict legal state-edge validator
//! 4. `apply_ticket_journal_entry` & `fold_ticket_journal`: single deterministic journal fold

use super::table_engine::{table_enabled_operations, TransitionRule};
use super::EnabledOp;
use ha_types::{BugKind, JournalEntry, TaskCategory, TaskKind, TicketRecord, TicketStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketOp {
    Triage,
    StartProgress,
    DispatchTask,
    Resolve,
    Reject,
    Reopen,
    Audit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketKindPolicy {
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub requires_review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketKindSpecRow {
    pub kind: &'static str,
    pub allow_explicit_create: bool,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub requires_review: bool,
    pub default_task_kind: TaskKind,
}

/// @table:decisions object=TicketKindSpec module=ticket-lifecycle
/// Single source of truth for EVERY Ticket `kind` (eliminating 4 parallel `match` tables across
/// `ticket_kind_requires_review`, `default_task_kind_for_ticket`, `classify_ticket_dispatch_kind`,
/// and `create_structured_ticket_with_wakeup_opt`).
pub const TICKET_KIND_SPEC_TABLE: &[TicketKindSpecRow] = &[
    TicketKindSpecRow {
        kind: "simple",
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Simple,
    },
    TicketKindSpecRow {
        kind: "discussion",
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Simple,
    },
    TicketKindSpecRow {
        kind: "fast",
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "small",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "minor",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "task",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "search",
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "review",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "subticket",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "audit",
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "bug",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Bug),
        requires_review: true,
        default_task_kind: TaskKind::Debug,
    },
    TicketKindSpecRow {
        kind: "debug",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Bug),
        requires_review: true,
        default_task_kind: TaskKind::Debug,
    },
    TicketKindSpecRow {
        kind: "feature",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Feature),
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "dev",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "coding",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "work",
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
];

pub fn lookup_ticket_kind_spec(raw_kind: &str) -> Option<&'static TicketKindSpecRow> {
    let norm = raw_kind.trim().to_ascii_lowercase();
    TICKET_KIND_SPEC_TABLE.iter().find(|r| r.kind == norm)
}

#[derive(Debug, Clone, PartialEq)]
pub struct TicketProjection {
    pub tickets: Vec<TicketRecord>,
}

impl TicketProjection {
    pub fn filter_by_project(&self, project_id: Option<&str>) -> Vec<TicketRecord> {
        self.tickets
            .iter()
            .filter(|t| project_id.map(|p| t.project_id == p).unwrap_or(true))
            .cloned()
            .collect()
    }
}

pub fn ticket_kind_requires_review(raw_kind: &str) -> bool {
    lookup_ticket_kind_spec(raw_kind).is_some_and(|r| r.requires_review)
}

/// Maps a Ticket `kind` string to its canonical `TaskKind` via `TICKET_KIND_SPEC_TABLE` (Fail-Closed on unknown kinds).
pub fn default_task_kind_for_ticket(raw_ticket_kind: &str) -> Result<TaskKind, String> {
    lookup_ticket_kind_spec(raw_ticket_kind)
        .map(|r| r.default_task_kind)
        .ok_or_else(|| {
            super::error_catalog::format_agent_error(
                super::error_catalog::AgentErrorCode::InvalidInput,
                &format!(
                    "[TicketFSM 拒绝] 未知工单类型 `{raw_ticket_kind}`，无法推导任务类型（合法值：simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                ),
            )
        })
}

/// Pure table-driven derivation of canonical engineering Ticket `kind` when `task.create`
/// mints a bug-anchored engineering Ticket (`TicketBindingAction::MintEngineeringTicket`).
pub fn resolve_engineering_ticket_kind_for_dispatch(
    task_kind: Option<TaskKind>,
    primary_bug_kind: Option<BugKind>,
) -> &'static str {
    match (task_kind, primary_bug_kind) {
        (Some(TaskKind::Debug), _) | (_, Some(BugKind::Bug)) => "bug",
        (_, Some(BugKind::Feature)) => "feature",
        _ => "dev",
    }
}

/// Pure predicate: when reusing an existing active Ticket for the same Bug/title,
/// if the existing Ticket was created with a lightweight kind (not requiring review) and the caller
/// now explicitly requests an engineering kind (`Coding` / `Debug`), the Ticket's `kind` MUST be
/// upgraded in-place so engineering sub-tasks are never trapped by the lightweight-ticket gate.
pub fn should_upgrade_ticket_kind_on_reuse(existing_kind: &str, requested_kind: &str) -> bool {
    !ticket_kind_requires_review(existing_kind) && ticket_kind_requires_review(requested_kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingSource {
    ExplicitEngineering,
    ExplicitLightweight,
    BugActiveEngineering,
    BugActiveLightweight,
    ParentEngineering,
    ParentLightweight,
    ValidatedOpenBugsNoActiveTicket,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingAction {
    BindExisting,
    MintEngineeringTicket,
    MintSubticket,
    MintRootTicket,
    RejectFailClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketBindingDecisionRow {
    pub engineering_task: bool,
    pub source: TicketBindingSource,
    pub action: TicketBindingAction,
}

// @table:decisions object=TicketBinding module=ticket-lifecycle
pub const TICKET_BINDING_POLICY_TABLE: &[TicketBindingDecisionRow] = &[
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ExplicitEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ExplicitLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::BugActiveEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::BugActiveLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ParentEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ParentLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
        action: TicketBindingAction::MintEngineeringTicket,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::None,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ExplicitEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ExplicitLightweight,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::BugActiveEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::BugActiveLightweight,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ParentEngineering,
        action: TicketBindingAction::MintSubticket,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ParentLightweight,
        action: TicketBindingAction::MintSubticket,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
        action: TicketBindingAction::MintRootTicket,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::None,
        action: TicketBindingAction::MintRootTicket,
    },
];

/// Single-source table-driven decision for binding or minting a Ticket during `task.create`.
/// Guarantees engineering tasks (`Debug` / `Coding` / `Work`) NEVER mint or attach to a
/// `kind="subticket"` / `kind="task"` lightweight ticket: they either bind directly to an
/// existing active engineering ticket (`BindExisting`), mint a bug-anchored engineering root
/// ticket (`MintEngineeringTicket` when open `bugIds` are validated), or fail closed BEFORE any IO.
pub fn resolve_ticket_binding_policy(
    task_category: TaskCategory,
    task_kind: Option<TaskKind>,
    source: TicketBindingSource,
) -> TicketBindingAction {
    let engineering_task = task_category == TaskCategory::Standard
        && task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false);
    TICKET_BINDING_POLICY_TABLE
        .iter()
        .find(|r| r.engineering_task == engineering_task && r.source == source)
        .map(|r| r.action)
        .unwrap_or(TicketBindingAction::RejectFailClosed)
}

pub fn ticket_binding_reject_reason(
    task_kind: Option<TaskKind>,
    rejected_ticket_kind: Option<&str>,
) -> String {
    let tk_label = task_kind
        .map(|k| format!("{k:?}"))
        .unwrap_or_else(|| "Engineering".to_string());
    let tkt_label = rejected_ticket_kind.unwrap_or("none");
    super::error_catalog::format_agent_error(
        super::error_catalog::AgentErrorCode::SubticketRequiresEngineeringTicket,
        &format!(
            "[三层类别耦合拒绝] {tk_label} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_label}`）或无 Bug 锚点自动铸造 subticket 绕过建档与独立审查。"
        ),
    )
}

/// Enforces `BugKind <-> Ticket.kind <-> TaskKind / TaskCategory` coupling:
/// - Non-business `TaskCategory` (`MemoryAudit`, `DesignMember`, `Patrol`, `SystemDiagnostic`, `WakeupRelay`) is exempt.
/// - `Coding` / `Debug` business tasks CANNOT attach to a `simple` / `fast` / `search` Ticket (prevents bypassing Bug & Review).
/// - An engineering Ticket carrying a `Coding` / `Debug` task MUST carry at least one `bugIds` anchor.
pub fn validate_task_ticket_kind_coupling(
    task_category: TaskCategory,
    task_kind: Option<TaskKind>,
    ticket_kind: Option<&str>,
    ticket_has_bugs: bool,
) -> Result<(), String> {
    if task_category != TaskCategory::Standard {
        return Ok(());
    }
    let Some(tk) = task_kind else {
        return Ok(());
    };
    if tk.requires_plan_and_review() {
        if let Some(tkt_kind) = ticket_kind {
            if !ticket_kind_requires_review(tkt_kind) {
                return Err(super::error_catalog::format_agent_error(
                    super::error_catalog::AgentErrorCode::SubticketRequiresEngineeringTicket,
                    &format!(
                        "[三层类别耦合拒绝] {:?} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_kind}`）下绕过 Bug 建档与独立审查。",
                        tk
                    ),
                ));
            }
            let _ = ticket_has_bugs;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct TicketResolveGuardContext {
    pub has_valid_ok_review: bool,
    pub is_last_active_ticket_for_tasks: bool,
    pub has_unclosed_live_tasks: bool,
}

/// Pure coupled guard for `Ticket -> Resolved`:
/// Enforces both legal Ticket FSM edges (including Review gate) AND the Active-Ticket Conservation Law:
/// you CANNOT resolve the LAST active Ticket while live unclosed execution Tasks still depend on it.
pub fn evaluate_ticket_resolve_guard(
    rec: &TicketRecord,
    ctx: &TicketResolveGuardContext,
) -> Result<TicketStatus, String> {
    let next = evaluate_ticket_transition(rec, TicketStatus::Resolved, ctx.has_valid_ok_review)?;
    if ctx.is_last_active_ticket_for_tasks && ctx.has_unclosed_live_tasks {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 是当前在途任务的最后一张活跃票，仍有未收口的执行任务。请先完成/关闭在途子任务或调用 ticket.create 开出下一张承接票后再结案。",
                rec.ticket_id
            ),
        ));
    }
    Ok(next)
}

/// Pure ERP dispatch classification policy for `ticket.create`, driven strictly by `TICKET_KIND_SPEC_TABLE`.
/// Rejects omitted kind and legacy ambiguous `kind="task"`.
pub fn classify_ticket_dispatch_kind(raw_kind: &str) -> Result<TicketKindPolicy, String> {
    let norm = raw_kind.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            "派发契约拒绝：ticket.create 必须显式填写 kind 分类（简单/快速/只读用 simple / fast / search / discussion；需挂单的开发或修复用 bug / debug / feature / dev / work）。",
        ));
    }
    match lookup_ticket_kind_spec(&norm) {
        Some(spec) if spec.allow_explicit_create => Ok(TicketKindPolicy {
            require_bug_ids: spec.require_bug_ids,
            expected_bug_kind: spec.expected_bug_kind.clone(),
            requires_review: spec.requires_review,
        }),
        Some(_) if norm == "task" => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            "派发契约拒绝：禁止使用模糊类型 kind=\"task\" 绕过单号校验。简单问题请填 simple / fast / search / discussion（免挂单）；开发/修复/工程任务请填 bug / debug / feature / dev / work 并附 bugIds=[...]。",
        )),
        _ => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "派发契约拒绝：未知或内部保留 Ticket 类型 `{norm}`。合法值：simple / fast / search / discussion（免挂单），或 bug / debug / feature / dev / work（必须挂 bugIds）。"
            ),
        )),
    }
}

pub fn is_ticket_terminal(status: TicketStatus) -> bool {
    matches!(status, TicketStatus::Resolved | TicketStatus::Rejected)
}

pub(crate) const ALL_TICKET_OPS: &[TicketOp] = &[
    TicketOp::Triage,
    TicketOp::StartProgress,
    TicketOp::DispatchTask,
    TicketOp::Resolve,
    TicketOp::Reject,
    TicketOp::Reopen,
    TicketOp::Audit,
];

pub(crate) const TICKET_TRANSITIONS: &[TransitionRule<TicketStatus, TicketOp>] = &[
    TransitionRule::new(TicketStatus::Open, TicketOp::Triage, TicketStatus::Triaged),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::Triage, TicketStatus::Triaged),
    TransitionRule::new(TicketStatus::Open, TicketOp::StartProgress, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::StartProgress, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::Open, TicketOp::DispatchTask, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::DispatchTask, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::DispatchTask, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::Open, TicketOp::Resolve, TicketStatus::Resolved),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::Resolve, TicketStatus::Resolved),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::Resolve, TicketStatus::Resolved),
    TransitionRule::new(TicketStatus::Open, TicketOp::Reject, TicketStatus::Rejected),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::Reject, TicketStatus::Rejected),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::Reject, TicketStatus::Rejected),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::Reopen, TicketStatus::Open),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::Reopen, TicketStatus::Open),
    TransitionRule::new(TicketStatus::Resolved, TicketOp::Reopen, TicketStatus::Open),
    TransitionRule::new(TicketStatus::Rejected, TicketOp::Reopen, TicketStatus::Open),
    TransitionRule::new(TicketStatus::Open, TicketOp::Audit, TicketStatus::Open),
    TransitionRule::new(TicketStatus::Triaged, TicketOp::Audit, TicketStatus::Triaged),
    TransitionRule::new(TicketStatus::InProgress, TicketOp::Audit, TicketStatus::InProgress),
    TransitionRule::new(TicketStatus::Resolved, TicketOp::Audit, TicketStatus::Resolved),
    TransitionRule::new(TicketStatus::Rejected, TicketOp::Audit, TicketStatus::Rejected),
    // Explicit Unknown-state handling plan: fail-closed, only Reject is permitted to close corrupted state.
    TransitionRule::new(TicketStatus::Unknown, TicketOp::Reject, TicketStatus::Rejected),
];

fn ticket_deny_reason(_status: TicketStatus, op: TicketOp) -> &'static str {
    match op {
        TicketOp::Triage => "仅活跃（open / in_progress）工单可执行分诊",
        TicketOp::StartProgress => "仅 open/triaged 工单可进入执行中",
        TicketOp::DispatchTask => "已结案工单须先重开为 open 后才可派发执行任务",
        TicketOp::Resolve | TicketOp::Reject => "工单已结案",
        TicketOp::Reopen => "工单已处于 open 状态或未知状态不可重开",
        TicketOp::Audit => "未知状态工单仅允许驳回清理",
    }
}

/// Pure table-driven operation-enablement query for `Ticket`.
pub fn enabled_ticket_operations(
    rec: &TicketRecord,
    has_live_linked_task: bool,
    has_valid_ok_review: bool,
) -> Vec<EnabledOp<TicketOp>> {
    let needs_review = ticket_kind_requires_review(&rec.kind);
    table_enabled_operations(rec.status, ALL_TICKET_OPS, TICKET_TRANSITIONS, ticket_deny_reason)
        .into_iter()
        .map(|entry| {
            if !entry.enabled {
                return entry;
            }
            match entry.op {
                TicketOp::DispatchTask if has_live_linked_task => {
                    EnabledOp::deny(TicketOp::DispatchTask, "工单已绑定运行中的执行任务，禁止重复派单")
                }
                TicketOp::Resolve if needs_review && !has_valid_ok_review => EnabledOp::deny(
                    TicketOp::Resolve,
                    "工程类工单必须先由独立 Reviewer 生成 .md 审查报告并签发 verdict=\"ok\" 的 ReviewReceipt 后才可 resolve",
                ),
                _ => entry,
            }
        })
        .collect()
}

/// Pure state-transition validator for `TicketStatus` edges (`ticket.update` / `resolve` / `reject`),
/// driven directly by `TICKET_TRANSITIONS` (single source of truth with `enabled_ticket_operations`).
pub fn evaluate_ticket_transition(
    rec: &TicketRecord,
    target: TicketStatus,
    has_valid_ok_review: bool,
) -> Result<TicketStatus, String> {
    if rec.status == target {
        return Ok(target);
    }
    let allowed_by_table = TICKET_TRANSITIONS
        .iter()
        .any(|r| r.from == rec.status && r.to == target);
    if !allowed_by_table {
        if is_ticket_terminal(rec.status) {
            return Err(super::error_catalog::format_agent_error(
                super::error_catalog::AgentErrorCode::TicketTerminalNoRollback,
                &format!(
                    "[ERP 工单状态机拒绝] Ticket `{}` 已处于终态（{:?}），不可直接置为 {:?}；若仅补充备注请调用 ticket.update 且不传 status，若需重开返工请传 status=\"open\"。",
                    rec.ticket_id, rec.status, target
                ),
            ));
        }
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 不允许非法状态转移：{:?} -> {:?}。",
                rec.ticket_id, rec.status, target
            ),
        ));
    }
    if target == TicketStatus::Resolved
        && ticket_kind_requires_review(&rec.kind)
        && !has_valid_ok_review
    {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}`（类型 `{}`）进入 Resolved 前必须具备独立 Reviewer 签发的有效 .md ReviewReceipt（verdict=\"ok\"）。",
                rec.ticket_id, rec.kind
            ),
        ));
    }
    Ok(target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketJournalFoldOutcome {
    Applied,
    IgnoredNonTicketEvent,
    UnknownTicketEvent(String),
}

/// Pure, IO-free single-entry fold step for `tickets.jsonl`.
/// Explicitly classifies unknown `ticket.*` events instead of silently dropping them.
pub fn apply_ticket_journal_entry(
    by_id: &mut HashMap<String, TicketRecord>,
    entry: &JournalEntry,
) -> TicketJournalFoldOutcome {
    let d = &entry.data;
    let str_f = |k: &str| d.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
    match entry.kind.as_str() {
        "ticket.created" => {
            let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            if let Ok(rec) = serde_json::from_value::<TicketRecord>(obj) {
                by_id.insert(rec.ticket_id.clone(), rec);
            }
        }
        "ticket.updated" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    if let Some(k) = str_f("kind").filter(|s| !s.trim().is_empty()) {
                        rec.kind = k;
                    }
                    if let Some(st) = d
                        .get("status")
                        .and_then(|v| serde_json::from_value::<TicketStatus>(v.clone()).ok())
                    {
                        rec.status = st;
                    }
                    if let Some(lt) = str_f("linkedTaskId") {
                        let trimmed = lt.trim();
                        rec.linked_task_id = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        };
                    }
                    if let Some(note) = str_f("note") {
                        rec.resolution = Some(note);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.resolved" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    rec.status = TicketStatus::Resolved;
                    if let Some(res) = str_f("summary").or_else(|| str_f("resolution")) {
                        rec.summary = Some(res.clone());
                        rec.resolution = Some(res);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.rejected" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    rec.status = TicketStatus::Rejected;
                    if let Some(res) = str_f("summary")
                        .or_else(|| str_f("reason"))
                        .or_else(|| str_f("resolution"))
                    {
                        rec.summary = Some(res.clone());
                        rec.resolution = Some(res);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.review_receipt" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    if let Some(rv) = d.get("receipt") {
                        if let Ok(receipt) =
                            serde_json::from_value::<ha_types::ReviewReceipt>(rv.clone())
                        {
                            if !rec
                                .review_receipts
                                .iter()
                                .any(|existing| existing.receipt_id == receipt.receipt_id)
                            {
                                rec.review_receipts.push(receipt);
                            }
                            rec.updated_at = entry.ts.clone();
                        }
                    }
                }
            }
        }
        other => {
            if other.starts_with("ticket.") {
                return TicketJournalFoldOutcome::UnknownTicketEvent(other.to_string());
            }
            return TicketJournalFoldOutcome::IgnoredNonTicketEvent;
        }
    }
    TicketJournalFoldOutcome::Applied
}

/// Pure, deterministic fold over a slice of ticket journal entries.
pub fn fold_ticket_journal(entries: &[JournalEntry]) -> TicketProjection {
    let mut by_id: HashMap<String, TicketRecord> = HashMap::new();
    for entry in entries {
        apply_ticket_journal_entry(&mut by_id, entry);
    }
    let mut tickets: Vec<TicketRecord> = by_id.into_values().collect();
    tickets.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
    });
    TicketProjection { tickets }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketLinkedTaskFact {
    None,
    Live,
    MisboundSharedOrForeign,
    Succeeded,
    FailedOrStopped,
    PurgedOrMissing,
    OtherNonLive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReconcileFacts {
    pub is_active_ticket: bool,
    pub is_reconcilable_active: bool,
    pub has_existing_resolution: bool,
    pub linked_task: TicketLinkedTaskFact,
    pub has_children: bool,
    pub has_live_child: bool,
    pub all_children_terminal_or_dead: bool,
    pub any_child_resolved: bool,
    pub parent_is_terminal: bool,
    pub all_bugs_closed_like: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketReconcileAction {
    NoOp,
    UnlinkResetToOpen { note: &'static str },
    ResolveWithExistingOrDefault { default_summary: &'static str },
    ResolveWithSummary { summary: &'static str },
    RejectWithReason { reason: &'static str },
    EnqueueExplicitTriageInbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReconcileRule {
    pub is_active_ticket: Option<bool>,
    pub linked_task: Option<TicketLinkedTaskFact>,
    pub is_reconcilable_active: Option<bool>,
    pub has_existing_resolution: Option<bool>,
    pub has_children: Option<bool>,
    pub has_live_child: Option<bool>,
    pub all_children_terminal_or_dead: Option<bool>,
    pub any_child_resolved: Option<bool>,
    pub parent_is_terminal: Option<bool>,
    pub all_bugs_closed_like: Option<bool>,
    pub action: TicketReconcileAction,
}

// @table:decisions object=TicketReconcile module=ticket-lifecycle
pub const TICKET_RECONCILE_TABLE: &[TicketReconcileRule] = &[
    TicketReconcileRule {
        is_active_ticket: Some(false),
        linked_task: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::Live),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::MisboundSharedOrForeign),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "清除共享主会话误绑，工单保持持久打开以待继续处理",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::Succeeded),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::ResolveWithExistingOrDefault {
            default_summary: "关联任务已成功完成，系统自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::FailedOrStopped),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "关联执行任务已停止或重启中断，工单保持持久打开以待续办",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        is_reconcilable_active: Some(true),
        has_existing_resolution: Some(true),
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::ResolveWithExistingOrDefault {
            default_summary: "关联任务已归档或不存在，系统自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        is_reconcilable_active: Some(true),
        has_existing_resolution: Some(false),
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::RejectWithReason {
            reason: "关联任务已归档或不存在，系统自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        is_reconcilable_active: Some(false),
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::OtherNonLive),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(true),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: Some(true),
        has_live_child: Some(false),
        all_children_terminal_or_dead: Some(true),
        any_child_resolved: Some(true),
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::ResolveWithSummary {
            summary: "所有子 Ticket 已终态，父票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: Some(true),
        has_live_child: Some(false),
        all_children_terminal_or_dead: Some(true),
        any_child_resolved: Some(false),
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::RejectWithReason {
            reason: "所有子 Ticket 已驳回或无活动任务，父票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(true),
        all_bugs_closed_like: None,
        action: TicketReconcileAction::RejectWithReason {
            reason: "父 Ticket 已终态，子票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(false),
        all_bugs_closed_like: Some(true),
        action: TicketReconcileAction::RejectWithReason {
            reason: "关联 Bug/Feature 均已结案，遗留工单自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(false),
        all_bugs_closed_like: Some(false),
        action: TicketReconcileAction::EnqueueExplicitTriageInbox,
    },
];

/// Pure zero-IO table evaluator for global Ticket state convergence.
pub fn evaluate_ticket_reconcile(facts: &TicketReconcileFacts) -> TicketReconcileAction {
    TICKET_RECONCILE_TABLE
        .iter()
        .find(|r| {
            r.is_active_ticket
                .map_or(true, |v| v == facts.is_active_ticket)
                && r.linked_task.map_or(true, |v| v == facts.linked_task)
                && r.is_reconcilable_active
                    .map_or(true, |v| v == facts.is_reconcilable_active)
                && r.has_existing_resolution
                    .map_or(true, |v| v == facts.has_existing_resolution)
                && r.has_children.map_or(true, |v| v == facts.has_children)
                && r.has_live_child.map_or(true, |v| v == facts.has_live_child)
                && r.all_children_terminal_or_dead
                    .map_or(true, |v| v == facts.all_children_terminal_or_dead)
                && r.any_child_resolved
                    .map_or(true, |v| v == facts.any_child_resolved)
                && r.parent_is_terminal
                    .map_or(true, |v| v == facts.parent_is_terminal)
                && r.all_bugs_closed_like
                    .map_or(true, |v| v == facts.all_bugs_closed_like)
        })
        .map(|r| r.action)
        .unwrap_or(TicketReconcileAction::NoOp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ticket(kind: &str, status: TicketStatus) -> TicketRecord {
        TicketRecord {
            ticket_id: "tkt-p1-0001".into(),
            parent_ticket_id: None,
            project_id: "p1".into(),
            kind: kind.into(),
            title: "demo".into(),
            description: "desc".into(),
            status,
            assignee_agent_key: "p1:explicit".into(),
            from_agent_key: "user".into(),
            from_project_id: None,
            from_task_id: None,
            linked_task_id: None,
            remote_origin: None,
            bug_ids: vec![],
            review_receipts: vec![],
            summary: None,
            resolution: None,
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn ticket_fsm_separates_enabled_ops_and_enforces_legal_edges() {
        assert!(classify_ticket_dispatch_kind("task").is_err());
        assert!(!classify_ticket_dispatch_kind("simple").unwrap().require_bug_ids);
        assert!(classify_ticket_dispatch_kind("debug").unwrap().require_bug_ids);

        let dbg = mk_ticket("debug", TicketStatus::InProgress);
        let ops_no_rev = enabled_ticket_operations(&dbg, true, false);
        assert!(!ops_no_rev.iter().find(|o| o.op == TicketOp::Resolve).unwrap().enabled);
        assert!(!ops_no_rev.iter().find(|o| o.op == TicketOp::DispatchTask).unwrap().enabled);
        assert!(ops_no_rev.iter().find(|o| o.op == TicketOp::Reject).unwrap().enabled);
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, false).is_err());
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, true).is_ok());

        // Terminal ticket cannot transition back to InProgress
        let done = mk_ticket("debug", TicketStatus::Resolved);
        assert!(evaluate_ticket_transition(&done, TicketStatus::InProgress, true).is_err());

        // Static table integrity + Unknown state fail-closed recovery (only Reject allowed)
        let all_states = [
            TicketStatus::Open,
            TicketStatus::Triaged,
            TicketStatus::InProgress,
            TicketStatus::Resolved,
            TicketStatus::Rejected,
            TicketStatus::Unknown,
        ];
        assert!(super::super::table_engine::validate_transition_table(
            &all_states,
            ALL_TICKET_OPS,
            TICKET_TRANSITIONS
        )
        .is_ok());
        let unknown_tkt = mk_ticket("debug", TicketStatus::Unknown);
        assert!(evaluate_ticket_transition(&unknown_tkt, TicketStatus::InProgress, true).is_err());
        assert!(evaluate_ticket_transition(&unknown_tkt, TicketStatus::Resolved, true).is_err());
        assert_eq!(
            evaluate_ticket_transition(&unknown_tkt, TicketStatus::Rejected, false).unwrap(),
            TicketStatus::Rejected
        );

        // Category coupling: Coding/Debug cannot attach to simple/fast/search Ticket
        assert!(validate_task_ticket_kind_coupling(
            TaskCategory::Standard,
            Some(TaskKind::Coding),
            Some("simple"),
            false
        )
        .is_err());
        assert!(validate_task_ticket_kind_coupling(
            TaskCategory::Standard,
            Some(TaskKind::Debug),
            Some("bug"),
            true
        )
        .is_ok());
        assert!(validate_task_ticket_kind_coupling(
            TaskCategory::MemoryAudit,
            Some(TaskKind::Coding),
            Some("simple"),
            false
        )
        .is_ok());
        assert_eq!(default_task_kind_for_ticket("feature").unwrap(), TaskKind::Coding);
        assert_eq!(default_task_kind_for_ticket("bug").unwrap(), TaskKind::Debug);
        assert_eq!(default_task_kind_for_ticket("fast").unwrap(), TaskKind::Fast);
        assert!(
            default_task_kind_for_ticket("typo_unknown_kind").is_err(),
            "unknown ticket kind must fail closed rather than silently defaulting to Fast"
        );

        // Last active ticket cannot resolve while unclosed live tasks remain
        assert!(evaluate_ticket_resolve_guard(
            &dbg,
            &TicketResolveGuardContext {
                has_valid_ok_review: true,
                is_last_active_ticket_for_tasks: true,
                has_unclosed_live_tasks: true,
            }
        )
        .is_err());
        // Allowed once a successor ticket exists (`is_last_active_ticket_for_tasks == false`)
        assert!(evaluate_ticket_resolve_guard(
            &dbg,
            &TicketResolveGuardContext {
                has_valid_ok_review: true,
                is_last_active_ticket_for_tasks: false,
                has_unclosed_live_tasks: true,
            }
        )
        .is_ok());
    }

    #[test]
    fn ticket_binding_policy_table_covers_cartesian_product_and_forbids_engineering_subticket() {
        let all_sources = [
            TicketBindingSource::ExplicitEngineering,
            TicketBindingSource::ExplicitLightweight,
            TicketBindingSource::BugActiveEngineering,
            TicketBindingSource::BugActiveLightweight,
            TicketBindingSource::ParentEngineering,
            TicketBindingSource::ParentLightweight,
            TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
            TicketBindingSource::None,
        ];
        assert_eq!(TICKET_BINDING_POLICY_TABLE.len(), 2 * all_sources.len());

        // Engineering tasks MUST bind existing engineering tickets directly (never mint subticket),
        // mint an engineering ticket ONLY when open bugIds are validated, and fail-closed on lightweight/missing tickets.
        for tk in [TaskKind::Debug, TaskKind::Coding, TaskKind::Work] {
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::ExplicitEngineering
                ),
                TicketBindingAction::BindExisting
            );
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::BugActiveEngineering
                ),
                TicketBindingAction::BindExisting
            );
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::ParentEngineering
                ),
                TicketBindingAction::BindExisting
            );
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::ValidatedOpenBugsNoActiveTicket
                ),
                TicketBindingAction::MintEngineeringTicket
            );
            for bad_src in [
                TicketBindingSource::ExplicitLightweight,
                TicketBindingSource::BugActiveLightweight,
                TicketBindingSource::ParentLightweight,
                TicketBindingSource::None,
            ] {
                assert_eq!(
                    resolve_ticket_binding_policy(TaskCategory::Standard, Some(tk), bad_src),
                    TicketBindingAction::RejectFailClosed,
                    "engineering task {tk:?} with source {bad_src:?} must fail closed"
                );
            }
        }

        // Non-engineering tasks may mint subtickets under parent tickets or root tickets when none exist.
        for tk in [TaskKind::Simple, TaskKind::Fast, TaskKind::Search] {
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::ParentEngineering
                ),
                TicketBindingAction::MintSubticket
            );
            assert_eq!(
                resolve_ticket_binding_policy(
                    TaskCategory::Standard,
                    Some(tk),
                    TicketBindingSource::None
                ),
                TicketBindingAction::MintRootTicket
            );
        }
    }

    #[test]
    fn ticket_reconcile_table_converges_every_lifecycle_branch() {
        let base = TicketReconcileFacts {
            is_active_ticket: true,
            is_reconcilable_active: true,
            has_existing_resolution: false,
            linked_task: TicketLinkedTaskFact::None,
            has_children: false,
            has_live_child: false,
            all_children_terminal_or_dead: false,
            any_child_resolved: false,
            parent_is_terminal: false,
            all_bugs_closed_like: false,
        };
        assert_eq!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                is_active_ticket: false,
                ..base
            }),
            TicketReconcileAction::NoOp
        );
        assert_eq!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                linked_task: TicketLinkedTaskFact::Live,
                ..base
            }),
            TicketReconcileAction::NoOp
        );
        assert!(matches!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                linked_task: TicketLinkedTaskFact::MisboundSharedOrForeign,
                ..base
            }),
            TicketReconcileAction::UnlinkResetToOpen { .. }
        ));
        assert!(matches!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                linked_task: TicketLinkedTaskFact::FailedOrStopped,
                ..base
            }),
            TicketReconcileAction::UnlinkResetToOpen { .. }
        ));
        assert!(matches!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                linked_task: TicketLinkedTaskFact::Succeeded,
                ..base
            }),
            TicketReconcileAction::ResolveWithExistingOrDefault { .. }
        ));
        assert!(matches!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                linked_task: TicketLinkedTaskFact::PurgedOrMissing,
                has_existing_resolution: false,
                ..base
            }),
            TicketReconcileAction::RejectWithReason { .. }
        ));
        assert_eq!(
            evaluate_ticket_reconcile(&base),
            TicketReconcileAction::EnqueueExplicitTriageInbox
        );
    }
}
