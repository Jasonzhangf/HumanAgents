//! Pure Table-Driven Task Dispatch Policy & Response Shaping Operator.
//!
//! Eliminates inline `if/match` hardcoding in `ha-runtime/src/dispatch/task/create.rs`
//! by converging gate-tier aliases, `TaskKind` bug-binding requirements, `SubagentRole`
//! routing defaults, and `nextActionHint` response shaping into static declarative tables.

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

#[derive(Debug, Clone, Copy)]
pub struct GateTierAliasRow {
    pub alias: &'static str,
    pub task_kind: TaskKind,
}

// @table:decisions module=task_dispatch
pub const GATE_TIER_ALIAS_TABLE: &[GateTierAliasRow] = &[
    GateTierAliasRow { alias: "fast", task_kind: TaskKind::Fast },
    GateTierAliasRow { alias: "simple", task_kind: TaskKind::Fast },
    GateTierAliasRow { alias: "small", task_kind: TaskKind::Fast },
    GateTierAliasRow { alias: "minor", task_kind: TaskKind::Fast },
    GateTierAliasRow { alias: "light", task_kind: TaskKind::Fast },
];

pub fn resolve_gate_tier_task_kind(raw_gate_tier: Option<&str>) -> Option<TaskKind> {
    let key = raw_gate_tier?.trim().to_ascii_lowercase();
    GATE_TIER_ALIAS_TABLE
        .iter()
        .find(|r| r.alias == key)
        .map(|r| r.task_kind)
}

/// Single-source maximum task derivation depth (`parent -> child` hops) across both
/// agent tool preflight (`op_task_create`) and kernel persistence (`TASK_CREATE_DISPATCH_DAG`).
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

// @table:decisions module=task_dispatch
pub const TASK_KIND_DISPATCH_TABLE: &[TaskKindDispatchRow] = &[
    TaskKindDispatchRow {
        task_kind: TaskKind::Debug,
        require_bug_ids: true,
        expected_bug_kind: Some(BugKind::Bug),
        kind_label: "debug",
    },
    TaskKindDispatchRow {
        task_kind: TaskKind::Coding,
        require_bug_ids: true,
        expected_bug_kind: None,
        kind_label: "dev/coding",
    },
    TaskKindDispatchRow {
        task_kind: TaskKind::Work,
        require_bug_ids: true,
        expected_bug_kind: None,
        kind_label: "work",
    },
    TaskKindDispatchRow {
        task_kind: TaskKind::Simple,
        require_bug_ids: false,
        expected_bug_kind: None,
        kind_label: "simple",
    },
    TaskKindDispatchRow {
        task_kind: TaskKind::Fast,
        require_bug_ids: false,
        expected_bug_kind: None,
        kind_label: "fast",
    },
    TaskKindDispatchRow {
        task_kind: TaskKind::Search,
        require_bug_ids: false,
        expected_bug_kind: None,
        kind_label: "search",
    },
];

pub fn lookup_task_kind_dispatch(task_kind: TaskKind) -> &'static TaskKindDispatchRow {
    TASK_KIND_DISPATCH_TABLE
        .iter()
        .find(|r| r.task_kind == task_kind)
        .expect("TASK_KIND_DISPATCH_TABLE must cover all TaskKind variants")
}

#[derive(Debug, Clone, Copy)]
pub struct DispatchResponseRow {
    pub caller_role: ConsoleAgentRole,
    pub next_action_hint: Option<&'static str>,
}

const EXPLICIT_CEO_NEXT_ACTION_HINT: &str = "任务已异步派发，下游完成后框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以承接其他项目，无需原地 sleep 轮询等待。";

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
    fn gate_tier_aliases_resolve_uniformly() {
        for alias in ["fast", "SIMPLE", " Small ", "minor", "light"] {
            assert_eq!(resolve_gate_tier_task_kind(Some(alias)), Some(TaskKind::Fast));
        }
        assert_eq!(resolve_gate_tier_task_kind(Some("complex")), None);
        assert_eq!(resolve_gate_tier_task_kind(None), None);
    }

    #[test]
    fn task_kind_dispatch_table_covers_all_variants() {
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
        }
        assert!(lookup_task_kind_dispatch(TaskKind::Debug).require_bug_ids);
        assert_eq!(
            lookup_task_kind_dispatch(TaskKind::Debug).expected_bug_kind,
            Some(BugKind::Bug)
        );
        assert!(!lookup_task_kind_dispatch(TaskKind::Simple).require_bug_ids);
    }

    #[test]
    fn subagent_role_dispatch_table_resolves_provider_role_keys() {
        assert_eq!(
            lookup_subagent_role_dispatch(SubagentRole::Reviewer).map(|r| r.provider_role_key),
            Some("task_review")
        );
        assert_eq!(
            lookup_subagent_role_dispatch(SubagentRole::Planner).map(|r| r.provider_role_key),
            Some("planner")
        );
        assert_eq!(
            lookup_subagent_role_dispatch(SubagentRole::Worker).and_then(|r| r.default_task_kind),
            None
        );
    }

    #[test]
    fn dispatch_response_table_emits_hint_only_for_explicit_and_ceo() {
        assert!(dispatch_next_action_hint(ConsoleAgentRole::Explicit).is_some());
        assert!(dispatch_next_action_hint(ConsoleAgentRole::Ceo).is_some());
        assert!(dispatch_next_action_hint(ConsoleAgentRole::Implicit).is_none());
        assert!(dispatch_next_action_hint(ConsoleAgentRole::Patrol).is_none());
    }

    #[test]
    fn dispatch_purpose_policy_table_covers_all_variants() {
        for kind in [
            DispatchPurposeKind::ApprovalReview,
            DispatchPurposeKind::MemoryReview,
            DispatchPurposeKind::MemoryReconcile,
            DispatchPurposeKind::MemoryAudit,
            DispatchPurposeKind::ProviderMonitor,
            DispatchPurposeKind::WakeupRelay,
        ] {
            let row = lookup_dispatch_purpose_policy(kind);
            assert_eq!(row.kind, kind);
            assert!(!row.requires_review_report);
        }
        assert!(lookup_dispatch_purpose_policy(DispatchPurposeKind::MemoryAudit).is_memory_background);
        assert!(lookup_dispatch_purpose_policy(DispatchPurposeKind::ProviderMonitor).skip_error_ceo_report);
    }
}
