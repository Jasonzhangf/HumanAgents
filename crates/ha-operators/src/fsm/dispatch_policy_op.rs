//! Pure Table-Driven Task Dispatch Policy & Response Shaping Operator.
//!
//! Task-kind and gate-tier classification now read directly from the single global
//! `SWARM_DISPATCH_KIND_TABLE` in `ticket_fsm_op.rs` (zero duplicate `TASK_KIND_DISPATCH_TABLE`
//! or `GATE_TIER_ALIAS_TABLE`).

use super::ticket_fsm_op::{lookup_swarm_dispatch_spec_for_task_kind, lookup_ticket_kind_spec};
use ha_types::{BugKind, ConsoleAgentRole, DispatchPurposeKind, SubagentRole, TaskKind};

#[derive(Debug, Clone, Copy)]
pub struct DispatchPurposePolicyRow {
    pub kind: DispatchPurposeKind,
    pub requires_review_report: bool,
    pub skip_error_ceo_report: bool,
    pub is_memory_background: bool,
}

// @table:decisions module=task_dispatch
pub const DISPATCH_PURPOSE_POLICY_TABLE: &[DispatchPurposePolicyRow] = &[
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::ApprovalReview,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::MemoryReview,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::MemoryReconcile,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::MemoryAudit,
        requires_review_report: false,
        skip_error_ceo_report: true,
        is_memory_background: true,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::ProviderMonitor,
        requires_review_report: false,
        skip_error_ceo_report: true,
        is_memory_background: false,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::WakeupRelay,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
];

pub fn lookup_dispatch_purpose_policy(kind: DispatchPurposeKind) -> &'static DispatchPurposePolicyRow {
    DISPATCH_PURPOSE_POLICY_TABLE
        .iter()
        .find(|r| r.kind == kind)
        .expect("DISPATCH_PURPOSE_POLICY_TABLE must cover all DispatchPurposeKind variants")
}

/// Resolves fast/lightweight gate-tier aliases directly from `SWARM_DISPATCH_KIND_TABLE`.
pub fn resolve_gate_tier_task_kind(raw_gate_tier: Option<&str>) -> Option<TaskKind> {
    let key = raw_gate_tier?.trim();
    if key.is_empty() {
        return None;
    }
    lookup_ticket_kind_spec(key)
        .filter(|spec| spec.is_gate_tier_fast_alias)
        .map(|_| TaskKind::Fast)
}

/// Single-source maximum task derivation depth (`parent -> child` hops).
pub const MAX_TASK_DERIVATION_DEPTH: usize = 5;

/// Single-source maximum concurrent active child tasks allowed under one parent task.
pub const MAX_ACTIVE_CHILDREN_PER_TASK: usize = 32;

#[derive(Debug, Clone, Copy)]
pub struct SubagentRoleDispatchRow {
    pub role: SubagentRole,
    pub default_task_kind: Option<TaskKind>,
    pub provider_role_key: &'static str,
    pub allows_write_scope: bool,
}

// @table:decisions module=task_dispatch
pub const SUBAGENT_ROLE_DISPATCH_TABLE: &[SubagentRoleDispatchRow] = &[
    SubagentRoleDispatchRow {
        role: SubagentRole::Reviewer,
        default_task_kind: Some(TaskKind::Search),
        provider_role_key: "task_review",
        allows_write_scope: false,
    },
    SubagentRoleDispatchRow {
        role: SubagentRole::Planner,
        default_task_kind: Some(TaskKind::Search),
        provider_role_key: "planner",
        allows_write_scope: false,
    },
    SubagentRoleDispatchRow {
        role: SubagentRole::Auditor,
        default_task_kind: Some(TaskKind::Search),
        provider_role_key: "auditor",
        allows_write_scope: false,
    },
    SubagentRoleDispatchRow {
        role: SubagentRole::Worker,
        default_task_kind: None,
        provider_role_key: "worker",
        allows_write_scope: true,
    },
];

pub fn lookup_subagent_role_dispatch(role: SubagentRole) -> Option<&'static SubagentRoleDispatchRow> {
    SUBAGENT_ROLE_DISPATCH_TABLE
        .iter()
        .find(|r| r.role == role)
}

#[derive(Debug, Clone)]
pub struct TaskKindDispatchRow {
    pub task_kind: TaskKind,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub kind_label: &'static str,
}

/// Pure projection from `SWARM_DISPATCH_KIND_TABLE` (single source of truth).
pub fn lookup_task_kind_dispatch(task_kind: TaskKind) -> TaskKindDispatchRow {
    let spec = lookup_swarm_dispatch_spec_for_task_kind(task_kind);
    TaskKindDispatchRow {
        task_kind,
        require_bug_ids: spec.require_bug_ids,
        expected_bug_kind: spec.expected_bug_kind.clone(),
        kind_label: spec.kind,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DispatchResponseRow {
    pub caller_role: ConsoleAgentRole,
    pub next_action_hint: Option<&'static str>,
}

const EXPLICIT_CEO_NEXT_ACTION_HINT: &str = "已异步派发 Swarm 任务，下游完成后框架会自动唤醒并把结果注入你的轮次上下文。如当前无其他立即可处理事项，可直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 让出推理槽位进入 IDLE 状态以随时响应新任务。";

// @table:protocols protocol=task_dispatch_response module=task_dispatch
pub const DISPATCH_RESPONSE_TABLE: &[DispatchResponseRow] = &[
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Explicit,
        next_action_hint: Some(EXPLICIT_CEO_NEXT_ACTION_HINT),
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Ceo,
        next_action_hint: Some(EXPLICIT_CEO_NEXT_ACTION_HINT),
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Implicit,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Memory,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Patrol,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Auditor,
        next_action_hint: None,
    },
];

pub fn dispatch_next_action_hint(caller_role: ConsoleAgentRole) -> Option<&'static str> {
    DISPATCH_RESPONSE_TABLE
        .iter()
        .find(|r| r.caller_role == caller_role)
        .and_then(|r| r.next_action_hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_tier_aliases_and_task_kinds_project_from_swarm_dispatch_kind_table() {
        for alias in ["fast", "SIMPLE", " Small ", "minor", "light"] {
            assert_eq!(resolve_gate_tier_task_kind(Some(alias)), Some(TaskKind::Fast));
        }
        assert_eq!(resolve_gate_tier_task_kind(Some("complex")), None);
        assert_eq!(resolve_gate_tier_task_kind(None), None);

        for kind in [
            TaskKind::Debug,
            TaskKind::Coding,
            TaskKind::Work,
            TaskKind::Simple,
            TaskKind::Fast,
            TaskKind::Search,
        ] {
            let row = lookup_task_kind_dispatch(kind);
            assert_eq!(row.task_kind, kind);
            assert_eq!(
                row.require_bug_ids,
                matches!(kind, TaskKind::Debug | TaskKind::Coding | TaskKind::Work)
            );
        }
        assert_eq!(
            lookup_task_kind_dispatch(TaskKind::Debug).expected_bug_kind,
            Some(BugKind::Bug)
        );
    }
}
