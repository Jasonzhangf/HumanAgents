//! Global Single-Source Dispatch Kind, Ticket Binding & Ticket FSM Operator.
//!
//! Converges `TICKET_KIND_SPEC_TABLE` (`SWARM_DISPATCH_KIND_TABLE`), `TASK_KIND_DISPATCH_TABLE`,
//! and `GATE_TIER_ALIAS_TABLE` into **ONE authoritative table (`SWARM_DISPATCH_KIND_TABLE`)**:
//! - Dispatch never blocks on pre-flight `bugIds` or missing `kind` (`require_bug_ids = false`;
//!   existing open `bugIds` are still validated and linked when provided, and inherited along the
//!   parent/ticket chain automatically).
//! - Independent Reviewer `.md` `ReviewReceipt` enforcement is strictly held at the formal
//!   settlement exit (`TicketOp::Resolve` / `ticket.resolve` for `requires_review == true`).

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
    pub is_gate_tier_fast_alias: bool,
    pub allow_explicit_create: bool,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub requires_review: bool,
    pub default_task_kind: TaskKind,
}

/// @table:decisions object=SwarmDispatchKindSpec module=ticket-lifecycle
/// Global single source of truth for EVERY dispatch/ticket `kind`, gate-tier alias, `TaskKind`
/// projection, optional Bug-kind validation, and exit-only Reviewer requirement.
pub const SWARM_DISPATCH_KIND_TABLE: &[TicketKindSpecRow] = &[
    TicketKindSpecRow {
        kind: "simple",
        is_gate_tier_fast_alias: true,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Simple,
    },
    TicketKindSpecRow {
        kind: "discussion",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Simple,
    },
    TicketKindSpecRow {
        kind: "fast",
        is_gate_tier_fast_alias: true,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "small",
        is_gate_tier_fast_alias: true,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "minor",
        is_gate_tier_fast_alias: true,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "light",
        is_gate_tier_fast_alias: true,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "task",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Fast,
    },
    TicketKindSpecRow {
        kind: "search",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "review",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "subticket",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "audit",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: false,
        require_bug_ids: false,
        expected_bug_kind: None,
        requires_review: false,
        default_task_kind: TaskKind::Search,
    },
    TicketKindSpecRow {
        kind: "bug",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Bug),
        requires_review: true,
        default_task_kind: TaskKind::Debug,
    },
    TicketKindSpecRow {
        kind: "debug",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Bug),
        requires_review: true,
        default_task_kind: TaskKind::Debug,
    },
    TicketKindSpecRow {
        kind: "feature",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Feature),
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "dev",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "coding",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Coding,
    },
    TicketKindSpecRow {
        kind: "work",
        is_gate_tier_fast_alias: false,
        allow_explicit_create: true,
        require_bug_ids: true,
        expected_bug_kind: None,
        requires_review: true,
        default_task_kind: TaskKind::Work,
    },
];

/// Compatibility alias pointing to the single global `SWARM_DISPATCH_KIND_TABLE`.
pub const TICKET_KIND_SPEC_TABLE: &[TicketKindSpecRow] = SWARM_DISPATCH_KIND_TABLE;

pub fn lookup_ticket_kind_spec(raw_kind: &str) -> Option<&'static TicketKindSpecRow> {
    let norm = raw_kind.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }
    SWARM_DISPATCH_KIND_TABLE.iter().find(|r| r.kind == norm)
}

pub fn lookup_swarm_dispatch_spec_for_task_kind(task_kind: TaskKind) -> &'static TicketKindSpecRow {
    let key = match task_kind {
        TaskKind::Debug => "debug",
        TaskKind::Coding => "coding",
        TaskKind::Work => "work",
        TaskKind::Simple => "simple",
        TaskKind::Fast => "fast",
        TaskKind::Search => "search",
    };
    SWARM_DISPATCH_KIND_TABLE
        .iter()
        .find(|r| r.kind == key)
        .expect("SWARM_DISPATCH_KIND_TABLE covers every TaskKind")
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

/// Maps a Ticket `kind` string to its canonical `TaskKind` via `SWARM_DISPATCH_KIND_TABLE` (Fail-Closed on unknown non-empty kinds).
pub fn default_task_kind_for_ticket(raw_ticket_kind: &str) -> Result<TaskKind, String> {
    lookup_ticket_kind_spec(raw_ticket_kind)
        .map(|r| r.default_task_kind)
        .ok_or_else(|| {
            super::error_catalog::format_agent_error(
                super::error_catalog::AgentErrorCode::InvalidInput,
                &format!(
                    "[TicketFSM 拒绝] 未知工单类型 `{raw_ticket_kind}`，无法推导任务类型（合法值：simple / fast / search / discussion / task / bug / debug / feature / dev / work）。"
                ),
            )
        })
}

/// Pure derivation of canonical engineering Ticket `kind` when `swarm.spawn` / `task.create`
/// mints an engineering root Ticket (`TicketBindingAction::MintEngineeringTicket`).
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

/// When reusing an existing active Ticket for the same Bug/title, upgrades lightweight `kind`
/// in-place if the caller requests an engineering kind requiring exit Review.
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

/// @table:decisions object=TicketBinding module=ticket-lifecycle
/// Non-blocking Swarm trace-binding table: binds existing tickets when provided or inherited,
/// mints engineering root tickets for top-level engineering work (even without pre-filed `bugIds`),
/// and mints subtickets under lightweight parent tickets without rejecting dispatch.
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
            "[三层类别耦合拒绝] {tk_label} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_label}`）或缺少有效业务档案（BUG-... / FEAT-...）直接派发。"
        ),
    )
}

/// Under Swarm post-hoc ledger tracking, pre-flight task creation never blocks on lightweight
/// ticket coupling; independent Review is strictly enforced at `ticket.resolve` / formal `task.close`.
pub fn validate_task_ticket_kind_coupling(
    task_category: TaskCategory,
    task_kind: Option<TaskKind>,
    ticket_kind: Option<&str>,
    _ticket_has_bugs: bool,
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
                        "[三层类别耦合拒绝] {:?} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_kind}`）下绕过业务档案与独立审查。",
                        tk
                    ),
                ));
            }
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
/// Enforces legal Ticket FSM edges (including independent ReviewReceipt gate at exit!) AND ensures
/// live running child tasks finish before resolving the ticket.
pub fn evaluate_ticket_resolve_guard(
    rec: &TicketRecord,
    ctx: &TicketResolveGuardContext,
) -> Result<TicketStatus, String> {
    let next = evaluate_ticket_transition(rec, TicketStatus::Resolved, ctx.has_valid_ok_review)?;
    if ctx.is_last_active_ticket_for_tasks && ctx.has_unclosed_live_tasks {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 仍有正在运行的执行子任务未完成。请等待在途 Worker/Leader 完成后再调用 ticket.resolve 结案。",
                rec.ticket_id
            ),
        ));
    }
    Ok(next)
}

/// Pure classification policy for `ticket.create`, driven strictly by `SWARM_DISPATCH_KIND_TABLE`.
/// Omitted `kind` defaults cleanly to `"simple"`; `"task"` is accepted; unknown bogus strings fail closed.
pub fn classify_ticket_dispatch_kind(raw_kind: &str) -> Result<TicketKindPolicy, String> {
    let norm = raw_kind.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            "派发契约拒绝：必须显式填写 kind 分类（简单/快速/只读用 simple / fast / search / discussion；工程开发或修复用 bug / debug / feature / dev / work 并附有效 bugIds）。",
        ));
    }
    if norm == "task" {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            "派发契约拒绝：禁止使用模糊类型 kind=\"task\"。请明确分类为 simple / fast / search / discussion 或 bug / debug / feature / dev / work。",
        ));
    }
    match lookup_ticket_kind_spec(&norm) {
        Some(spec) if spec.allow_explicit_create => Ok(TicketKindPolicy {
            require_bug_ids: spec.require_bug_ids,
            expected_bug_kind: spec.expected_bug_kind.clone(),
            requires_review: spec.requires_review,
        }),
        _ => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "派发契约拒绝：未知或内部保留 Ticket 类型 `{norm}`。合法值：simple / fast / search / discussion（免挂单），或 bug / debug / feature / dev / work（必须挂有效未关闭 bugIds）。"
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

/// Pure state-transition validator for `TicketStatus` edges (`ticket.update` / `resolve` / `reject`).
/// Strictly enforces independent Reviewer `.md` `ReviewReceipt` at the `TicketStatus::Resolved` exit!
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
    fn swarm_dispatch_kind_table_enforces_strict_preflight_and_exit_review_gate() {
        assert!(classify_ticket_dispatch_kind("").is_err());
        assert!(classify_ticket_dispatch_kind("task").is_err());
        assert!(!classify_ticket_dispatch_kind("simple").unwrap().require_bug_ids);
        assert!(classify_ticket_dispatch_kind("debug").unwrap().require_bug_ids);
        assert!(classify_ticket_dispatch_kind("debug").unwrap().requires_review);
        assert!(classify_ticket_dispatch_kind("bogus_unknown").is_err());

        // Exit gate (`TicketOp::Resolve`) strictly enforces independent Reviewer .md ReviewReceipt
        let dbg = mk_ticket("debug", TicketStatus::InProgress);
        let ops_no_rev = enabled_ticket_operations(&dbg, true, false);
        assert!(!ops_no_rev.iter().find(|o| o.op == TicketOp::Resolve).unwrap().enabled);
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, false).is_err());
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, true).is_ok());

        let done = mk_ticket("debug", TicketStatus::Resolved);
        assert!(evaluate_ticket_transition(&done, TicketStatus::InProgress, true).is_err());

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
        assert_eq!(default_task_kind_for_ticket("feature").unwrap(), TaskKind::Coding);
        assert_eq!(default_task_kind_for_ticket("bug").unwrap(), TaskKind::Debug);
        assert_eq!(default_task_kind_for_ticket("fast").unwrap(), TaskKind::Fast);
        assert!(default_task_kind_for_ticket("typo_unknown_kind").is_err());
    }

    #[test]
    fn ticket_binding_policy_table_enforces_strict_engineering_archive_coupling() {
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
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Coding),
                TicketBindingSource::ValidatedOpenBugsNoActiveTicket
            ),
            TicketBindingAction::MintEngineeringTicket
        );
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Coding),
                TicketBindingSource::None
            ),
            TicketBindingAction::RejectFailClosed
        );
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Debug),
                TicketBindingSource::ParentLightweight
            ),
            TicketBindingAction::RejectFailClosed
        );
    }
}
