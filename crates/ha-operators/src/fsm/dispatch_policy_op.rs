//! Pure Table-Driven Swarm Dispatch Admission, Role Topology, Archive Validation & Collaboration Policy.
//!
//! Single authoritative zero-IO verdict module for Direction A (and shared handoff to Direction B's
//! `ticket_fsm_op.rs`, `dispatch/ticket_bug.rs`, `review_gate.rs`, and `dispatch/escalation_comm.rs`):
//! 1. `SWARM_DISPATCH_ADMISSION_TABLE`: classifies dispatch `kind` / `taskKind`, rejects missing top-level
//!    kinds, unknown kinds, and fuzzy `kind="task"`, and defines archive & review requirements.
//! 2. `parse_swarm_spawn_role_strict` + `evaluate_swarm_role_and_target_admission`: enforces Contract 2
//!    (`Explicit` classifies & hands off; `Implicit` is the sole Swarm Leader per engineering task;
//!    `CEO` / `Explicit` never directly spawn leaf `Worker`s; cross-project targets only `<project>:explicit`;
//!    zero synonym role fallbacks).
//! 3. `validate_dispatch_archive_facts`: validates explicit or parent-inherited `Bug` / `Feature` archives
//!    for existence, same-project scope, open status, and kind match before any side effect.
//! 4. `evaluate_swarm_send_task_admission` + `resolve_collab_delivery_event_id`: pre-write state
//!    admission for `swarm.send` (distinguishing `IdleYielded` from `ClosedSucceeded` with zero `task.input`
//!    side effects on rejection) and content-independent event identity for collaboration idempotency.

use super::approval_policy_op::{lookup_role_scope_and_tool, resolve_role_profile_id, RoleProfileId};
use super::error_catalog::{format_agent_error, AgentErrorCode};
use ha_types::{
    agent_key_for_project, canonical_project_id, default_explicit_agent_for_project,
    default_implicit_agent_for_project, is_global_project, parse_canonical_agent_key, BugKind,
    ConsoleAgentRole, DispatchPurpose, DispatchPurposeKind, SubagentRole, TaskKind,
    TaskSnapshot, TaskStage, TaskStatus, DEFAULT_GLOBAL_PROJECT_ID,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchPurposePolicyRow {
    pub kind: DispatchPurposeKind,
    pub requires_review_report: bool,
    pub skip_error_ceo_report: bool,
    pub is_memory_background: bool,
}

// @table:decisions object=DispatchPurposePolicy module=task_dispatch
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
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::DeadUpstreamAudit,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::DeadUpstreamCleanup,
        requires_review_report: false,
        skip_error_ceo_report: false,
        is_memory_background: false,
    },
];

pub fn lookup_dispatch_purpose_policy(kind: DispatchPurposeKind) -> &'static DispatchPurposePolicyRow {
    appsdk_table_engine::find_rule(DISPATCH_PURPOSE_POLICY_TABLE, |r| r.kind == kind).expect("unique table rule")
        .expect("DISPATCH_PURPOSE_POLICY_TABLE must cover all DispatchPurposeKind variants")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentRoleDispatchRow {
    pub role: SubagentRole,
    pub default_task_kind: Option<TaskKind>,
    pub provider_role_key: &'static str,
    pub allows_write_scope: bool,
}

// @table:decisions object=SubagentRole module=task_dispatch
pub const SUBAGENT_ROLE_DISPATCH_TABLE: &[SubagentRoleDispatchRow] = &[
    SubagentRoleDispatchRow {
        role: SubagentRole::Reviewer,
        default_task_kind: Some(TaskKind::Search),
        provider_role_key: "task_review",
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
    SubagentRoleDispatchRow {
        role: SubagentRole::TechMaster,
        default_task_kind: None,
        provider_role_key: "tech_master",
        allows_write_scope: true,
    },
];

pub fn lookup_subagent_role_dispatch(role: SubagentRole) -> Option<&'static SubagentRoleDispatchRow> {
    appsdk_table_engine::find_rule(SUBAGENT_ROLE_DISPATCH_TABLE, |r| r.role == role).expect("unique table rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanonicalDispatchKind {
    Simple,
    Fast,
    Search,
    Discussion,
    Bug,
    Debug,
    Feature,
    Dev,
    Work,
}

impl CanonicalDispatchKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Fast => "fast",
            Self::Search => "search",
            Self::Discussion => "discussion",
            Self::Bug => "bug",
            Self::Debug => "debug",
            Self::Feature => "feature",
            Self::Dev => "dev",
            Self::Work => "work",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveRequirement {
    /// `simple`, `fast`, `search`, `discussion`: zero business archive required.
    None,
    /// `bug`, `debug`: requires >= 1 active open `BugKind::Bug` in the same project.
    ActiveBug,
    /// `feature`: requires >= 1 active open `BugKind::Feature` in the same project.
    ActiveFeature,
    /// `dev` (`coding`), `work`: requires >= 1 active open `Bug` OR `Feature` in the same project.
    ActiveBugOrFeature,
}

impl ArchiveRequirement {
    pub const fn requires_archive(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const fn expected_single_bug_kind(self) -> Option<BugKind> {
        match self {
            Self::ActiveBug => Some(BugKind::Bug),
            Self::ActiveFeature => Some(BugKind::Feature),
            Self::None | Self::ActiveBugOrFeature => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchReviewPolicy {
    Exempt,
    RequiredOnEngineeringDelivery,
    RequiredAlways,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmDispatchAdmissionRow {
    pub canonical_kind: CanonicalDispatchKind,
    pub wire_name: &'static str,
    pub task_kind: TaskKind,
    pub default_for_task_kind: bool,
    pub archive_requirement: ArchiveRequirement,
    pub review_policy: DispatchReviewPolicy,
}

// Single-source declarative dispatch admission table.
pub const SWARM_DISPATCH_ADMISSION_TABLE: &[SwarmDispatchAdmissionRow] = &[
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Simple,
        wire_name: "simple",
        task_kind: TaskKind::Simple,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::Exempt,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Fast,
        wire_name: "fast",
        task_kind: TaskKind::Fast,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::Exempt,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Search,
        wire_name: "search",
        task_kind: TaskKind::Search,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::Exempt,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Discussion,
        wire_name: "discussion",
        task_kind: TaskKind::Simple,
        default_for_task_kind: false,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::Exempt,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Bug,
        wire_name: "bug",
        task_kind: TaskKind::Debug,
        default_for_task_kind: false,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Debug,
        wire_name: "debug",
        task_kind: TaskKind::Debug,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Feature,
        wire_name: "feature",
        task_kind: TaskKind::Coding,
        default_for_task_kind: false,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Dev,
        wire_name: "dev",
        task_kind: TaskKind::Coding,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Work,
        wire_name: "work",
        task_kind: TaskKind::Work,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::None,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchWireKindAliasRow {
    pub raw_alias: &'static str,
    pub canonical_wire_name: &'static str,
}

// @table:protocols protocol=dispatch_wire_kind_alias module=task_dispatch
pub const DISPATCH_WIRE_KIND_ALIAS_TABLE: &[DispatchWireKindAliasRow] = &[
    DispatchWireKindAliasRow {
        raw_alias: "simple",
        canonical_wire_name: "simple",
    },
    DispatchWireKindAliasRow {
        raw_alias: "fast",
        canonical_wire_name: "fast",
    },
    DispatchWireKindAliasRow {
        raw_alias: "search",
        canonical_wire_name: "search",
    },
    DispatchWireKindAliasRow {
        raw_alias: "discussion",
        canonical_wire_name: "discussion",
    },
    DispatchWireKindAliasRow {
        raw_alias: "bug",
        canonical_wire_name: "bug",
    },
    DispatchWireKindAliasRow {
        raw_alias: "debug",
        canonical_wire_name: "debug",
    },
    DispatchWireKindAliasRow {
        raw_alias: "feature",
        canonical_wire_name: "feature",
    },
    DispatchWireKindAliasRow {
        raw_alias: "dev",
        canonical_wire_name: "dev",
    },
    DispatchWireKindAliasRow {
        raw_alias: "coding",
        canonical_wire_name: "dev",
    },
    DispatchWireKindAliasRow {
        raw_alias: "work",
        canonical_wire_name: "work",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateTierRow {
    pub wire_tier: &'static str,
    pub task_kind: TaskKind,
}

// @table:protocols protocol=dispatch_gate_tier module=task_dispatch
pub const GATE_TIER_TABLE: &[GateTierRow] = &[
    GateTierRow {
        wire_tier: "fast",
        task_kind: TaskKind::Fast,
    },
    GateTierRow {
        wire_tier: "simple",
        task_kind: TaskKind::Simple,
    },
];

pub fn try_lookup_admission_by_wire_kind_with_tables<'a>(
    raw: &str,
    aliases: &[DispatchWireKindAliasRow],
    admissions: &'a [SwarmDispatchAdmissionRow],
) -> Result<Option<&'a SwarmDispatchAdmissionRow>, &'static str> {
    let norm = raw.trim().to_ascii_lowercase();
    let Some(alias) = appsdk_table_engine::find_rule(aliases, |row| row.raw_alias == norm)? else {
        return Ok(None);
    };
    appsdk_table_engine::find_rule(admissions, |row| row.wire_name == alias.canonical_wire_name)
}

pub fn try_lookup_admission_by_wire_kind(
    raw: &str,
) -> Result<Option<&'static SwarmDispatchAdmissionRow>, &'static str> {
    try_lookup_admission_by_wire_kind_with_tables(
        raw,
        DISPATCH_WIRE_KIND_ALIAS_TABLE,
        SWARM_DISPATCH_ADMISSION_TABLE,
    )
}

pub fn lookup_admission_by_wire_kind(raw: &str) -> Option<&'static SwarmDispatchAdmissionRow> {
    try_lookup_admission_by_wire_kind(raw).ok().flatten()
}

pub fn try_lookup_admission_by_task_kind(
    task_kind: TaskKind,
) -> Result<Option<&'static SwarmDispatchAdmissionRow>, &'static str> {
    appsdk_table_engine::find_rule(SWARM_DISPATCH_ADMISSION_TABLE, |row| {
        row.task_kind == task_kind && row.default_for_task_kind
    })
}

pub fn lookup_admission_by_task_kind(task_kind: TaskKind) -> &'static SwarmDispatchAdmissionRow {
    try_lookup_admission_by_task_kind(task_kind)
        .expect("SWARM_DISPATCH_ADMISSION_TABLE must have unique defaults")
        .expect("SWARM_DISPATCH_ADMISSION_TABLE must cover all TaskKind variants")
}

/// Canonical fast/simple gate-tier lookup via `GATE_TIER_TABLE` (legacy synonyms ablated).
pub fn resolve_gate_tier_task_kind(raw_gate_tier: Option<&str>) -> Option<TaskKind> {
    let key = raw_gate_tier?.trim();
    if key.is_empty() {
        return None;
    }
    let norm = key.to_ascii_lowercase();
    appsdk_table_engine::find_rule(GATE_TIER_TABLE, |row| row.wire_tier == norm)
        .ok()
        .flatten()
        .map(|row| row.task_kind)
}



#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchScopeKind {
    CrossProjectToExplicit,
    SameProjectToImplicitLeader,
    SameProjectReadonlySubagent,
    SameProjectWorkerSubagent,
}

impl DispatchScopeKind {
    pub fn from_route(route: &SwarmTopologyRoute) -> Result<Self, String> {
        match route {
            SwarmTopologyRoute::CrossProjectToTargetExplicit { .. } => {
                Ok(Self::CrossProjectToExplicit)
            }
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. } => {
                Ok(Self::SameProjectToImplicitLeader)
            }
            SwarmTopologyRoute::SameProjectSpawnSubagent { subagent_role, .. } => {
                let row = appsdk_table_engine::find_rule(SUBAGENT_ROLE_DISPATCH_TABLE, |r| {
                    r.role == *subagent_role
                })
                .map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("SUBAGENT_ROLE_DISPATCH_TABLE 规则冲突：{code}"),
                    )
                })?
                .ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("未声明的子任务角色：{subagent_role:?}"),
                    )
                })?;
                if row.default_task_kind.is_some() {
                    Ok(Self::SameProjectReadonlySubagent)
                } else {
                    Ok(Self::SameProjectWorkerSubagent)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchKindScope {
    TopLevel,
    ReadonlySubagent,
    WorkerSubagent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitKindMatch {
    Absent,
    Consistent,
    InternalSubtaskManaged,
    ConflictsWithParentOrRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindSource {
    ExplicitTaskKind,
    ExplicitGateTier,
    SubagentRoleDefault,
    ParentTaskKind,
    BoundTicketKind,
    DefaultWork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindRejectReason {
    ExplicitConflictsWithParentOrRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKindSourceVerdict {
    Use(TaskKindSource),
    Reject(TaskKindRejectReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskKindSourceRule {
    pub scope: Option<DispatchKindScope>,
    pub explicit_match: ExplicitKindMatch,
    pub explicit_via_gate_tier: Option<bool>,
    pub has_parent_kind: Option<bool>,
    pub has_bound_ticket_kind: Option<bool>,
    pub verdict: TaskKindSourceVerdict,
}

// @table:decisions object=TaskKindSource module=task_dispatch
pub const TASK_KIND_SOURCE_TABLE: &[TaskKindSourceRule] = &[
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::ConflictsWithParentOrRole,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Reject(
            TaskKindRejectReason::ExplicitConflictsWithParentOrRole,
        ),
    },
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::Consistent,
        explicit_via_gate_tier: Some(false),
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ExplicitTaskKind),
    },
    TaskKindSourceRule {
        scope: None,
        explicit_match: ExplicitKindMatch::Consistent,
        explicit_via_gate_tier: Some(true),
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ExplicitGateTier),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::ReadonlySubagent),
        explicit_match: ExplicitKindMatch::InternalSubtaskManaged,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::SubagentRoleDefault),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::InternalSubtaskManaged,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(true),
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ParentTaskKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::TopLevel),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: Some(true),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::BoundTicketKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::TopLevel),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: Some(false),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::DefaultWork),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::ReadonlySubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: None,
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::SubagentRoleDefault),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(true),
        has_bound_ticket_kind: None,
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::ParentTaskKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(false),
        has_bound_ticket_kind: Some(true),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::BoundTicketKind),
    },
    TaskKindSourceRule {
        scope: Some(DispatchKindScope::WorkerSubagent),
        explicit_match: ExplicitKindMatch::Absent,
        explicit_via_gate_tier: None,
        has_parent_kind: Some(false),
        has_bound_ticket_kind: Some(false),
        verdict: TaskKindSourceVerdict::Use(TaskKindSource::DefaultWork),
    },
];

fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDispatchKindAdmission {
    pub admission: &'static SwarmDispatchAdmissionRow,
    pub source: TaskKindSource,
}

/// Table-driven task-kind source & admission evaluation via `appsdk_table_engine::find_rule`.
/// Rejects fuzzy `"task"`, unknown kinds/tiers, explicit-vs-gateTier conflicts,
/// explicit-vs-parent/role conflicts, and rule-table conflicts fail-closed with zero side effects.
pub fn evaluate_dispatch_kind_admission_with_source_using_table(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
    source_rules: &[TaskKindSourceRule],
) -> Result<ResolvedDispatchKindAdmission, String> {
    let norm_task_kind = raw_task_kind.map(str::trim).filter(|s| !s.is_empty());
    let norm_gate_tier = raw_gate_tier.map(str::trim).filter(|s| !s.is_empty());

    let parsed_task_kind = match norm_task_kind {
        Some(raw) if raw.eq_ignore_ascii_case("task") => {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "派发准入拒绝：严禁使用模糊类型 `task`；请明确指定 `simple` / `fast` / `search` / `discussion`（轻量免挂单）或 `bug` / `debug` / `feature` / `dev` / `work`（工程类须关联有效业务档案）。",
            ));
        }
        Some(raw) => {
            let row = try_lookup_admission_by_wire_kind(raw)
                .map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("派发准入表规则冲突：{code}"),
                    )
                })?
                .ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "派发准入拒绝：未知的任务类型 `{raw}`；仅支持 `simple` / `fast` / `search` / `discussion` / `bug` / `debug` / `feature` / `dev` / `work`。"
                        ),
                    )
                })?;
            Some(row)
        }
        None => None,
    };

    let parsed_gate_tier = match norm_gate_tier {
        Some(gt) if gt.eq_ignore_ascii_case("task") => {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "派发准入拒绝：严禁使用模糊类型 `task`；请明确指定 `simple` / `fast` / `search` / `discussion`（轻量免挂单）或 `bug` / `debug` / `feature` / `dev` / `work`（工程类须关联有效业务档案）。",
            ));
        }
        Some(gt) => {
            let row = if let Some(tk) = resolve_gate_tier_task_kind(Some(gt)) {
                Some(lookup_admission_by_task_kind(tk))
            } else {
                try_lookup_admission_by_wire_kind(gt).map_err(|code| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("派发准入表规则冲突：{code}"),
                    )
                })?
            };
            Some(row.ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "派发准入拒绝：未知的 gateTier `{gt}`（仅支持标准类型 simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                    ),
                )
            })?)
        }
        None => None,
    };

    let role_default_kind = match subagent_role {
        Some(sr) => appsdk_table_engine::find_rule(SUBAGENT_ROLE_DISPATCH_TABLE, |r| r.role == sr)
            .map_err(|code| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!("SUBAGENT_ROLE_DISPATCH_TABLE 规则冲突：{code}"),
                )
            })?
            .and_then(|r| r.default_task_kind),
        None => None,
    };
    let scope = match (subagent_role, role_default_kind) {
        (None, _) => DispatchKindScope::TopLevel,
        (Some(_), Some(_)) => DispatchKindScope::ReadonlySubagent,
        (Some(_), None) => DispatchKindScope::WorkerSubagent,
    };

    let parsed_bound_ticket = match bound_active_ticket_kind
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("task"))
    {
        Some(tkt_kind) => try_lookup_admission_by_wire_kind(tkt_kind).map_err(|code| {
            format_agent_error(
                AgentErrorCode::OperationFailed,
                &format!("派发准入表规则冲突：{code}"),
            )
        })?,
        None => None,
    };

    let explicit_row = parsed_task_kind.or(parsed_gate_tier);
    let explicit_via_gate_tier = parsed_task_kind.is_none() && parsed_gate_tier.is_some();
    let explicit_match = match explicit_row {
        None => ExplicitKindMatch::Absent,
        Some(chosen) => match scope {
            DispatchKindScope::TopLevel => ExplicitKindMatch::Consistent,
            DispatchKindScope::ReadonlySubagent => {
                if role_default_kind.is_some_and(|rk| chosen.task_kind != rk) {
                    ExplicitKindMatch::InternalSubtaskManaged
                } else {
                    ExplicitKindMatch::Consistent
                }
            }
            DispatchKindScope::WorkerSubagent => match inherited_parent_kind {
                Some(pk) if chosen.task_kind == pk => ExplicitKindMatch::Consistent,
                Some(pk)
                    if chosen.task_kind.requires_plan_and_review()
                        && !pk.requires_plan_and_review() =>
                {
                    ExplicitKindMatch::ConflictsWithParentOrRole
                }
                Some(_) => ExplicitKindMatch::InternalSubtaskManaged,
                None => ExplicitKindMatch::Consistent,
            },
        },
    };

    let rule = appsdk_table_engine::find_rule(source_rules, |r| {
        opt_eq(r.scope, scope)
            && r.explicit_match == explicit_match
            && opt_eq(r.explicit_via_gate_tier, explicit_via_gate_tier)
            && opt_eq(r.has_parent_kind, inherited_parent_kind.is_some())
            && opt_eq(r.has_bound_ticket_kind, parsed_bound_ticket.is_some())
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("TASK_KIND_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "TASK_KIND_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH），拒绝静默兜底。",
        )
    })?;

    match rule.verdict {
        TaskKindSourceVerdict::Use(source) => {
            let admission = match source {
                TaskKindSource::ExplicitTaskKind => {
                    parsed_task_kind.expect("ExplicitTaskKind requires parsed_task_kind")
                }
                TaskKindSource::ExplicitGateTier => {
                    parsed_gate_tier.expect("ExplicitGateTier requires parsed_gate_tier")
                }
                TaskKindSource::SubagentRoleDefault => lookup_admission_by_task_kind(
                    role_default_kind.expect("SubagentRoleDefault requires role_default_kind"),
                ),
                TaskKindSource::ParentTaskKind => lookup_admission_by_task_kind(
                    inherited_parent_kind.expect("ParentTaskKind requires inherited_parent_kind"),
                ),
                TaskKindSource::BoundTicketKind => {
                    parsed_bound_ticket.expect("BoundTicketKind requires parsed_bound_ticket")
                }
                TaskKindSource::DefaultWork => lookup_admission_by_task_kind(TaskKind::Work),
            };
            Ok(ResolvedDispatchKindAdmission { admission, source })
        }
        TaskKindSourceVerdict::Reject(TaskKindRejectReason::ExplicitConflictsWithParentOrRole) => {
            let chosen = explicit_row.expect("conflict implies explicit row");
            match scope {
                DispatchKindScope::ReadonlySubagent => {
                    if chosen.task_kind.requires_plan_and_review()
                        && role_default_kind.is_some_and(|pk| !pk.requires_plan_and_review())
                    {
                        return Err(format_agent_error(
                            AgentErrorCode::SubticketRequiresEngineeringTicket,
                            &format!(
                                "[三层类别耦合拒绝] 派发类型冲突：只读子角色（planner/reviewer/auditor）固定为只读 Search 类别，严禁传入工程类 taskKind `{}`（{:?}）；请省略 taskKind（自动按只读角色默认 Search）或显式传 `search`（此拒绝来自只读子角色本身，而非继承自父任务）。",
                                chosen.wire_name, chosen.task_kind
                            ),
                        ));
                    }
                    Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "只读子角色类型冲突：显式 taskKind `{}`（{:?}）与只读子角色默认类型 `{:?}` 冲突，请省略 taskKind 或显式传 `search`。",
                            chosen.wire_name, chosen.task_kind, role_default_kind
                        ),
                    ))
                }
                DispatchKindScope::WorkerSubagent => {
                    if chosen.task_kind.requires_plan_and_review()
                        && inherited_parent_kind.is_some_and(|pk| !pk.requires_plan_and_review())
                    {
                        return Err(format_agent_error(
                            AgentErrorCode::SubticketRequiresEngineeringTicket,
                            &format!(
                                "[三层类别耦合拒绝] 派发类型冲突：显式 taskKind `{}`（{:?}）与父任务类型 `{:?}` 冲突，禁止在轻量父任务下静默覆盖为工程类型。",
                                chosen.wire_name, chosen.task_kind, inherited_parent_kind
                            ),
                        ));
                    }
                    Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "派发类型冲突：显式 taskKind `{}`（{:?}）与父任务继承类型 `{:?}` 冲突，请省略 taskKind 继承或保持一致。",
                            chosen.wire_name, chosen.task_kind, inherited_parent_kind
                        ),
                    ))
                }
                DispatchKindScope::TopLevel => {
                    unreachable!("top-level scope has no parent/role kind conflict");
                }
            }
        }
    }
}

pub fn evaluate_dispatch_kind_admission_with_source(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
) -> Result<ResolvedDispatchKindAdmission, String> {
    evaluate_dispatch_kind_admission_with_source_using_table(
        raw_task_kind,
        raw_gate_tier,
        subagent_role,
        inherited_parent_kind,
        bound_active_ticket_kind,
        TASK_KIND_SOURCE_TABLE,
    )
}

/// Evaluates dispatch kind classification strictly per Contract 3 using `TASK_KIND_SOURCE_TABLE`
/// and `SWARM_DISPATCH_ADMISSION_TABLE` via `appsdk_table_engine`.
pub fn evaluate_dispatch_kind_admission(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
) -> Result<&'static SwarmDispatchAdmissionRow, String> {
    evaluate_dispatch_kind_admission_with_source(
        raw_task_kind,
        raw_gate_tier,
        subagent_role,
        inherited_parent_kind,
        bound_active_ticket_kind,
    )
    .map(|resolved| resolved.admission)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchDeliveryMode {
    Parallel,
    Queue,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchDeliveryModeRow {
    pub wire_mode: &'static str,
    pub mode: DispatchDeliveryMode,
}

// @table:protocols protocol=dispatch_delivery_mode module=task_dispatch
pub const DISPATCH_DELIVERY_MODE_TABLE: &[DispatchDeliveryModeRow] = &[
    DispatchDeliveryModeRow {
        wire_mode: "parallel",
        mode: DispatchDeliveryMode::Parallel,
    },
    DispatchDeliveryModeRow {
        wire_mode: "queue",
        mode: DispatchDeliveryMode::Queue,
    },
    DispatchDeliveryModeRow {
        wire_mode: "steer",
        mode: DispatchDeliveryMode::Steer,
    },
];

pub fn parse_dispatch_delivery_mode(raw: Option<&str>) -> Result<DispatchDeliveryMode, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DispatchDeliveryMode::Parallel);
    };
    let norm = trimmed.to_ascii_lowercase();
    let row = appsdk_table_engine::find_rule(DISPATCH_DELIVERY_MODE_TABLE, |r| {
        r.wire_mode == norm
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("DISPATCH_DELIVERY_MODE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!("未知的 deliveryMode `{trimmed}`（仅支持 parallel / queue / steer）。"),
        )
    })?;
    Ok(row.mode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveSource {
    ExplicitBugIds,
    ExplicitTicketBugs,
    ParentTaskLineage,
    NoneRequiredOrEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveSourceRule {
    pub scope: DispatchScopeKind,
    pub has_explicit_bug_ids: bool,
    pub has_explicit_ticket: Option<bool>,
    pub archive_source: ArchiveSource,
    pub persist_bug_ids_on_task: bool,
}

// @table:decisions object=DispatchArchiveSource module=task_dispatch
pub const ARCHIVE_SOURCE_TABLE: &[ArchiveSourceRule] = &[
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::NoneRequiredOrEmpty,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::NoneRequiredOrEmpty,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::ParentTaskLineage,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::ParentTaskLineage,
        persist_bug_ids_on_task: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSource {
    TargetProjectDefault,
    ExplicitWorktreeCwd,
    InheritParentWorktree,
    FallbackProjectCwd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteScopePolicy {
    KeepSoftHint,
    ClearForControlPlaneHandoff,
    StripForReadonlyRoleAndFlag,
    KeepEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSourceRule {
    pub scope: DispatchScopeKind,
    pub has_explicit_worktree_cwd: Option<bool>,
    pub has_parent_worktree_cwd: Option<bool>,
    pub has_requested_write_scope: Option<bool>,
    pub workspace_source: WorkspaceSource,
    pub write_scope_policy: WriteScopePolicy,
}

// @table:decisions object=DispatchWorkspaceSource module=task_dispatch
pub const WORKSPACE_SOURCE_TABLE: &[WorkspaceSourceRule] = &[
    WorkspaceSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_worktree_cwd: None,
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::TargetProjectDefault,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyPolicy {
    /// Preserve explicit `dependsOn` and `dependencyRequirements` across all scopes (never drop on cross-project).
    PreserveExplicit,
    /// Preserve explicit dependencies and append queue-order predecessor (`afterTaskId` or active peer).
    PreserveAndAppendQueueOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyPolicyRule {
    pub scope: Option<DispatchScopeKind>,
    pub delivery_mode: DispatchDeliveryMode,
    pub policy: DependencyPolicy,
}

// @table:decisions object=DispatchDependencyPolicy module=task_dispatch
pub const DEPENDENCY_POLICY_TABLE: &[DependencyPolicyRule] = &[
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Parallel,
        policy: DependencyPolicy::PreserveExplicit,
    },
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Steer,
        policy: DependencyPolicy::PreserveExplicit,
    },
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Queue,
        policy: DependencyPolicy::PreserveAndAppendQueueOrder,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSource {
    SubagentRoleConfiguredDefault,
    ExplicitProviderArg,
    RuntimeRoleDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSourceRule {
    pub role_has_configured_provider: bool,
    pub has_explicit_provider_id: Option<bool>,
    pub source: ProviderSource,
}

// @table:decisions object=DispatchProviderSource module=task_dispatch
pub const PROVIDER_SOURCE_TABLE: &[ProviderSourceRule] = &[
    ProviderSourceRule {
        role_has_configured_provider: true,
        has_explicit_provider_id: None,
        source: ProviderSource::SubagentRoleConfiguredDefault,
    },
    ProviderSourceRule {
        role_has_configured_provider: false,
        has_explicit_provider_id: Some(true),
        source: ProviderSource::ExplicitProviderArg,
    },
    ProviderSourceRule {
        role_has_configured_provider: false,
        has_explicit_provider_id: Some(false),
        source: ProviderSource::RuntimeRoleDefault,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionOwnerPolicy {
    TargetExplicitViaCrossTicket,
    SameProjectImplicitLeader,
    SameProjectSubagentUnderParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchTicketBindingPolicy {
    ReuseExplicitCrossTicket,
    MintCrossProjectTicket,
    BindExistingInboundTicket,
    InheritActiveParentTicket,
    NoTicket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentBindingPolicy {
    ForbiddenOnCrossProject,
    DetachedPeerFromSharedSession,
    BindSameProjectParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionOwnerRule {
    pub scope: DispatchScopeKind,
    pub caller_is_shared_main_session: Option<bool>,
    pub has_explicit_ticket: Option<bool>,
    pub has_explicit_bug_ids: Option<bool>,
    pub has_inheritable_parent_ticket: Option<bool>,
    pub execution_owner: ExecutionOwnerPolicy,
    pub ticket_binding: DispatchTicketBindingPolicy,
    pub parent_binding: ParentBindingPolicy,
}

// @table:decisions object=DispatchExecutionOwner module=task_dispatch
pub const EXECUTION_OWNER_TABLE: &[ExecutionOwnerRule] = &[
    ExecutionOwnerRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        caller_is_shared_main_session: None,
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::TargetExplicitViaCrossTicket,
        ticket_binding: DispatchTicketBindingPolicy::ReuseExplicitCrossTicket,
        parent_binding: ParentBindingPolicy::ForbiddenOnCrossProject,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        caller_is_shared_main_session: None,
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::TargetExplicitViaCrossTicket,
        ticket_binding: DispatchTicketBindingPolicy::MintCrossProjectTicket,
        parent_binding: ParentBindingPolicy::ForbiddenOnCrossProject,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::BindExistingInboundTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::BindExistingInboundTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(true),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::InheritActiveParentTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(true),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::InheritActiveParentTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(false),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(false),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(true),
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(true),
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        caller_is_shared_main_session: None,
        has_explicit_ticket: None,
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectSubagentUnderParent,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        caller_is_shared_main_session: None,
        has_explicit_ticket: None,
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectSubagentUnderParent,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartConditionPolicy {
    SteerExistingLiveTask,
    DeferredToInbox,
    HoldEnqueueUntilInboundTicketBound,
    EnqueueWaitingDependencies,
    EnqueueImmediate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartConditionRule {
    pub delivery_mode: Option<DispatchDeliveryMode>,
    pub has_live_steer_target: Option<bool>,
    pub deferred: Option<bool>,
    pub requires_inbound_ticket_bind: Option<bool>,
    pub has_reusable_implicit_for_ticket: Option<bool>,
    pub has_dependencies: Option<bool>,
    pub policy: StartConditionPolicy,
}

// @table:decisions object=DispatchStartCondition module=task_dispatch
pub const START_CONDITION_TABLE: &[StartConditionRule] = &[
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(true),
        deferred: None,
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::SteerExistingLiveTask,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateDispatchFacts {
    pub scope: DispatchScopeKind,
    pub caller_is_shared_main_session: bool,
    pub task_kind_source: TaskKindSource,
    pub delivery_mode: DispatchDeliveryMode,
    pub has_explicit_bug_ids: bool,
    pub has_explicit_ticket: bool,
    pub has_inheritable_parent_ticket: bool,
    pub has_explicit_worktree_cwd: bool,
    pub has_parent_worktree_cwd: bool,
    pub has_requested_write_scope: bool,
    pub role_has_configured_provider: bool,
    pub has_explicit_provider_id: bool,
    pub has_live_steer_target: bool,
    pub deferred: bool,
    pub has_reusable_implicit_for_ticket: bool,
    pub has_dependencies: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCreateDispatchPlan {
    pub task_kind_source: TaskKindSource,
    pub archive_source: ArchiveSource,
    pub persist_bug_ids_on_task: bool,
    pub workspace_source: WorkspaceSource,
    pub write_scope_policy: WriteScopePolicy,
    pub dependency_policy: DependencyPolicy,
    pub provider_source: ProviderSource,
    pub execution_owner: ExecutionOwnerPolicy,
    pub ticket_binding: DispatchTicketBindingPolicy,
    pub parent_binding: ParentBindingPolicy,
    pub start_condition: StartConditionPolicy,
}

pub struct TaskCreateDispatchTables<'a> {
    pub archive_rules: &'a [ArchiveSourceRule],
    pub workspace_rules: &'a [WorkspaceSourceRule],
    pub dependency_rules: &'a [DependencyPolicyRule],
    pub provider_rules: &'a [ProviderSourceRule],
    pub execution_owner_rules: &'a [ExecutionOwnerRule],
    pub start_condition_rules: &'a [StartConditionRule],
}

impl Default for TaskCreateDispatchTables<'static> {
    fn default() -> Self {
        Self {
            archive_rules: ARCHIVE_SOURCE_TABLE,
            workspace_rules: WORKSPACE_SOURCE_TABLE,
            dependency_rules: DEPENDENCY_POLICY_TABLE,
            provider_rules: PROVIDER_SOURCE_TABLE,
            execution_owner_rules: EXECUTION_OWNER_TABLE,
            start_condition_rules: START_CONDITION_TABLE,
        }
    }
}

pub fn evaluate_task_create_dispatch_plan_with_tables(
    facts: TaskCreateDispatchFacts,
    tables: &TaskCreateDispatchTables<'_>,
) -> Result<TaskCreateDispatchPlan, String> {
    let archive_row = appsdk_table_engine::find_rule(tables.archive_rules, |r| {
        r.scope == facts.scope
            && r.has_explicit_bug_ids == facts.has_explicit_bug_ids
            && opt_eq(r.has_explicit_ticket, facts.has_explicit_ticket)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("ARCHIVE_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "ARCHIVE_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let workspace_row = appsdk_table_engine::find_rule(tables.workspace_rules, |r| {
        r.scope == facts.scope
            && opt_eq(r.has_explicit_worktree_cwd, facts.has_explicit_worktree_cwd)
            && opt_eq(r.has_parent_worktree_cwd, facts.has_parent_worktree_cwd)
            && opt_eq(r.has_requested_write_scope, facts.has_requested_write_scope)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("WORKSPACE_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "WORKSPACE_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let dependency_row = appsdk_table_engine::find_rule(tables.dependency_rules, |r| {
        opt_eq(r.scope, facts.scope) && r.delivery_mode == facts.delivery_mode
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("DEPENDENCY_POLICY_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "DEPENDENCY_POLICY_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let provider_row = appsdk_table_engine::find_rule(tables.provider_rules, |r| {
        r.role_has_configured_provider == facts.role_has_configured_provider
            && opt_eq(r.has_explicit_provider_id, facts.has_explicit_provider_id)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("PROVIDER_SOURCE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "PROVIDER_SOURCE_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let owner_row = appsdk_table_engine::find_rule(tables.execution_owner_rules, |r| {
        r.scope == facts.scope
            && opt_eq(
                r.caller_is_shared_main_session,
                facts.caller_is_shared_main_session,
            )
            && opt_eq(r.has_explicit_ticket, facts.has_explicit_ticket)
            && opt_eq(r.has_explicit_bug_ids, facts.has_explicit_bug_ids)
            && opt_eq(
                r.has_inheritable_parent_ticket,
                facts.has_inheritable_parent_ticket,
            )
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("EXECUTION_OWNER_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "EXECUTION_OWNER_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    let requires_inbound_ticket_bind = matches!(
        owner_row.ticket_binding,
        DispatchTicketBindingPolicy::BindExistingInboundTicket
            | DispatchTicketBindingPolicy::InheritActiveParentTicket
    );
    let start_row = appsdk_table_engine::find_rule(tables.start_condition_rules, |r| {
        opt_eq(r.delivery_mode, facts.delivery_mode)
            && opt_eq(r.has_live_steer_target, facts.has_live_steer_target)
            && opt_eq(r.deferred, facts.deferred)
            && opt_eq(r.requires_inbound_ticket_bind, requires_inbound_ticket_bind)
            && opt_eq(
                r.has_reusable_implicit_for_ticket,
                facts.has_reusable_implicit_for_ticket,
            )
            && opt_eq(r.has_dependencies, facts.has_dependencies)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("START_CONDITION_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "START_CONDITION_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    Ok(TaskCreateDispatchPlan {
        task_kind_source: facts.task_kind_source,
        archive_source: archive_row.archive_source,
        persist_bug_ids_on_task: archive_row.persist_bug_ids_on_task,
        workspace_source: workspace_row.workspace_source,
        write_scope_policy: workspace_row.write_scope_policy,
        dependency_policy: dependency_row.policy,
        provider_source: provider_row.source,
        execution_owner: owner_row.execution_owner,
        ticket_binding: owner_row.ticket_binding,
        parent_binding: owner_row.parent_binding,
        start_condition: start_row.policy,
    })
}

pub fn evaluate_task_create_dispatch_plan(
    facts: TaskCreateDispatchFacts,
) -> Result<TaskCreateDispatchPlan, String> {
    evaluate_task_create_dispatch_plan_with_tables(facts, &TaskCreateDispatchTables::default())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestedSwarmRole {
    Lead,
    Subagent(SubagentRole),
}

/// Strict parser for `role` / `subagentRole` / `subagent_role`.
/// Ablates legacy synonym fallbacks (`"implementer"`, `"leader"`) and `.ok().or_else(...)` silent
/// downgrades: any unrecognized non-empty value fails closed before any side effect.
pub fn parse_swarm_spawn_role_strict(
    raw_role: Option<&str>,
) -> Result<Option<RequestedSwarmRole>, String> {
    let Some(trimmed) = raw_role.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "lead" => Ok(Some(RequestedSwarmRole::Lead)),
        "worker" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        "reviewer" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        "auditor" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        "tech_master" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster))),
        other => Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "派发准入拒绝：非法或已废止的 Swarm 角色 `{other}`（仅允许 `lead` / `worker` / `reviewer` / `auditor` / `tech_master`，禁止同义词静默回退）。"
            ),
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmTopologyRoute {
    /// Cross-project delegation: ONLY allowed from `Ceo` or `Explicit` to `<target_proj>:explicit`.
    /// Must create/reuse cross-project Ticket, keep `parent_task_id = None`, and never bind `linked_task_id` to shared Explicit session.
    CrossProjectToTargetExplicit {
        target_project_id: String,
        target_explicit_key: String,
    },
    /// Same-project execution handoff: `Explicit` (or `Ceo` in global project) hands off execution
    /// to `<project>:implicit` as the SOLE Swarm Leader for that task (0 synthetic tickets minted).
    SameProjectHandoffToImplicitLeader {
        project_id: String,
        implicit_leader_key: String,
    },
    /// Internal Swarm fan-out: `Implicit` Swarm Leader spawns leaf `Worker` / `Reviewer` / `Auditor`
    /// subtasks (0 subtickets minted, inheriting parent's business archive).
    SameProjectSpawnSubagent {
        project_id: String,
        assignee_agent_key: String,
        subagent_role: SubagentRole,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameProjectSwarmCallerClass {
    ExplicitOrCeo,
    Implicit,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameProjectSwarmRoleVerdict {
    HandoffToImplicitLeader,
    SpawnSubagent(SubagentRole),
    RejectExplicitSubagentReviewRole,
    RejectImplicitNestedLead,
    RejectCallerRoleNotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SameProjectSwarmRoleAdmissionRow {
    pub caller_class: SameProjectSwarmCallerClass,
    pub requested_role: Option<Option<RequestedSwarmRole>>,
    pub verdict: SameProjectSwarmRoleVerdict,
}

// @table:decisions object=SameProjectSwarmRoleAdmission module=dispatch_policy_op
pub const SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE: &[SameProjectSwarmRoleAdmissionRow] = &[
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(None),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Lead)),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        verdict: SameProjectSwarmRoleVerdict::HandoffToImplicitLeader,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        verdict: SameProjectSwarmRoleVerdict::RejectExplicitSubagentReviewRole,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::ExplicitOrCeo,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        verdict: SameProjectSwarmRoleVerdict::RejectExplicitSubagentReviewRole,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Lead)),
        verdict: SameProjectSwarmRoleVerdict::RejectImplicitNestedLead,
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(None),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Worker),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Reviewer),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Implicit,
        requested_role: Some(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        verdict: SameProjectSwarmRoleVerdict::SpawnSubagent(SubagentRole::Auditor),
    },
    SameProjectSwarmRoleAdmissionRow {
        caller_class: SameProjectSwarmCallerClass::Other,
        requested_role: None,
        verdict: SameProjectSwarmRoleVerdict::RejectCallerRoleNotAllowed,
    },
];

/// Evaluates caller authority, single-Swarm-Leader discipline (Contract 2), and cross-project
/// encapsulation (Contract 1) before any ticket/task side effect.
pub fn evaluate_swarm_role_and_target_admission(
    caller_holder: &str,
    caller_subagent_role: Option<SubagentRole>,
    caller_is_design_member: bool,
    caller_project_id: Option<&str>,
    explicit_to_agent_key: Option<&str>,
    raw_requested_role: Option<&str>,
) -> Result<SwarmTopologyRoute, String> {
    let caller_canonical = parse_canonical_agent_key(caller_holder).map_err(|e| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!("调用方身份 `{caller_holder}` 非法：{e}"),
        )
    })?;
    let caller_profile = resolve_role_profile_id(
        caller_canonical.role,
        caller_subagent_role,
        caller_is_design_member,
        false,
    );

    let requested_role = parse_swarm_spawn_role_strict(raw_requested_role)?;
    let caller_proj_norm = caller_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| canonical_project_id(s).to_string())
        .unwrap_or_else(|| caller_canonical.project_id.clone());

    let target_canonical = match explicit_to_agent_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_to) => Some(parse_canonical_agent_key(raw_to).map_err(|e| {
            format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("目标 toAgentKey `{raw_to}` 非法：{e}"),
            )
        })?),
        None => None,
    };
    if let Some(ref tc) = target_canonical {
        if tc.role == ConsoleAgentRole::Ceo && !tc.is_global {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("非法目标 `{}`：CEO 仅存在于全局作用域 {}。", tc.canonical, ha_types::DEFAULT_CEO_AGENT_KEY),
            ));
        }
    }

    let target_proj_norm = target_canonical
        .as_ref()
        .map(|tc| tc.project_id.clone())
        .unwrap_or_else(|| caller_proj_norm.clone());
    let is_cross_project = !target_proj_norm.is_empty() && target_proj_norm != caller_proj_norm;

    if is_cross_project {
        if let Some(ref tc) = target_canonical {
            let target_scope = lookup_role_scope_and_tool(resolve_role_profile_id(
                tc.role,
                None,
                false,
                false,
            ));
            if !target_scope.external_inbound_allowed {
                let expected_exp = default_explicit_agent_for_project(&target_proj_norm);
                return Err(format_agent_error(
                    AgentErrorCode::CrossProjectAccessDenied,
                    &format!(
                        "跨项目封装红线：外部禁止直接访问或派发其他项目的内部角色（{}），跨项目委托只能发往目标项目显式入口（{expected_exp}）。",
                        tc.canonical
                    ),
                ));
            }
        }
        if caller_profile == RoleProfileId::Implicit {
            return Err(format_agent_error(
                AgentErrorCode::CrossProjectAccessDenied,
                "跨项目封装红线（跨项目元任务递归拦截）：Implicit Swarm Leader 仅负责本项目内部执行编排，禁止跨项目派发；跨项目诉求请交回 Explicit / CEO 委托。",
            ));
        }
        if matches!(requested_role, Some(RequestedSwarmRole::Subagent(_))) {
            return Err(format_agent_error(
                AgentErrorCode::CrossProjectAccessDenied,
                "跨项目封装红线：跨项目委托只能交由目标项目 Explicit 接单分诊，禁止跨项目直接指定内部 worker / reviewer / auditor 子角色。",
            ));
        }
        return Ok(SwarmTopologyRoute::CrossProjectToTargetExplicit {
            target_explicit_key: default_explicit_agent_for_project(&target_proj_norm),
            target_project_id: target_proj_norm,
        });
    }

    // Same-project routing:
    let effective_proj = if target_proj_norm.is_empty() {
        DEFAULT_GLOBAL_PROJECT_ID.to_string()
    } else {
        target_proj_norm
    };
    let caller_class = match caller_profile {
        RoleProfileId::Explicit | RoleProfileId::Ceo => SameProjectSwarmCallerClass::ExplicitOrCeo,
        RoleProfileId::Implicit => SameProjectSwarmCallerClass::Implicit,
        _ => SameProjectSwarmCallerClass::Other,
    };
    let rule = appsdk_table_engine::find_rule(SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE, |r| {
        r.caller_class == caller_class
            && r.requested_role
                .is_none_or(|expected| expected == requested_role)
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            "SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE 无匹配规则（TABLE_NO_MATCH）。",
        )
    })?;

    match rule.verdict {
        SameProjectSwarmRoleVerdict::HandoffToImplicitLeader => {
            if let Some(ref tc) = target_canonical {
                if !matches!(
                    tc.role,
                    ConsoleAgentRole::Implicit
                        | ConsoleAgentRole::Explicit
                        | ConsoleAgentRole::Ceo
                ) {
                    return Err(format_agent_error(
                        AgentErrorCode::RoleToolNotAllowed,
                        &format!(
                            "同项目移交目标非法：Explicit / CEO 同项目执行移交只能面向本项目唯一 Swarm Leader（{}），禁止投递给 `{}`。",
                            default_implicit_agent_for_project(&effective_proj),
                            tc.canonical
                        ),
                    ));
                }
            }
            Ok(SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                implicit_leader_key: default_implicit_agent_for_project(&effective_proj),
                project_id: effective_proj,
            })
        }
        SameProjectSwarmRoleVerdict::RejectExplicitSubagentReviewRole => Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "同项目派发拒绝：Explicit / CEO 禁止直接指定内部只读角色 `reviewer` / `auditor`（严禁静默降级为新的 Lead，避免同一任务出现多个 Lead）。请使用 `swarm.send(taskId=\"<原Lead任务ID>\", ...)` 指示原任务的 Implicit Lead 内部派生独立 `reviewer` 并绑定交付版本签发 ReviewReceipt。",
        )),
        SameProjectSwarmRoleVerdict::RejectImplicitNestedLead => Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "Swarm 拓扑深度限制：Implicit 已是当前工程任务唯一 Swarm Leader，严禁嵌套派生下级 `lead`（禁止 Lead -> Lead 套娃）；请直接派生 `worker` / `reviewer` / `auditor` 子任务。",
        )),
        SameProjectSwarmRoleVerdict::SpawnSubagent(sub_role) => {
            if let Some(ref tc) = target_canonical {
                if tc.role != ConsoleAgentRole::Implicit {
                    return Err(format_agent_error(
                        AgentErrorCode::RoleToolNotAllowed,
                        &format!(
                            "Implicit 内部子任务只能在 `{}` 执行域内运行，禁止通过 swarm.spawn 反向派发给 `{}`（如需向上汇报或跨项目请求请通过 turn.end / ask.agent）。",
                            default_implicit_agent_for_project(&effective_proj),
                            tc.canonical
                        ),
                    ));
                }
            }
            Ok(SwarmTopologyRoute::SameProjectSpawnSubagent {
                assignee_agent_key: agent_key_for_project(&effective_proj, ConsoleAgentRole::Implicit),
                project_id: effective_proj,
                subagent_role: sub_role,
            })
        }
        SameProjectSwarmRoleVerdict::RejectCallerRoleNotAllowed => Err(format_agent_error(
            AgentErrorCode::RoleToolNotAllowed,
            "当前角色无权调用 swarm.spawn / task.create 派生子任务，请由主流程完成。",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchBugFact {
    pub bug_id: String,
    pub project_id: String,
    pub kind: BugKind,
    pub is_closed_like: bool,
}

/// Validates business archive (`Bug` / `Feature`) associations for both top-level dispatches and
/// internal subtask inheritance (Contract 3):
/// - Any explicitly passed nonexistent `bugIds` (`missing_bug_ids`) fail closed immediately.
/// - Every candidate archive MUST belong to `target_project_id` (strict canonical project match)
///   and MUST NOT be closed/resolved.
/// - Required archive types (`ActiveBug`, `ActiveFeature`, `ActiveBugOrFeature`) enforce presence
///   and exact kind matching (`Bug` vs `Feature`).
pub fn validate_dispatch_archive_facts(
    target_project_id: &str,
    admission: &SwarmDispatchAdmissionRow,
    resolved_facts: &[DispatchBugFact],
    missing_bug_ids: &[String],
) -> Result<Vec<String>, String> {
    if let Some(missing) = missing_bug_ids.first() {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!(
                "派发契约拒绝：bugIds 中的业务档案 `{missing}` 不存在（严禁静默丢弃无效单号）。请先用 bug.search 核实或 bug.create 建档。"
            ),
        ));
    }

    let canon_target = canonical_project_id(target_project_id);
    let target_is_global = is_global_project(canon_target);
    let mut validated_ids: Vec<String> = Vec::new();

    for fact in resolved_facts {
        let canon_bug_proj = canonical_project_id(&fact.project_id);
        let bug_is_global = is_global_project(canon_bug_proj);
        if target_is_global != bug_is_global || (!target_is_global && canon_bug_proj != canon_target) {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：业务档案 `{}` 归属项目 `{}`，与目标派发项目 `{canon_target}` 不一致（严禁跨项目盗用业务档案）。",
                    fact.bug_id, fact.project_id
                ),
            ));
        }
        if fact.is_closed_like {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：业务档案 `{}` 已处于关闭/已解决状态，严禁绑定到新派发任务。请先调用 bug.reopen 或建立新档案。",
                    fact.bug_id
                ),
            ));
        }
        if !validated_ids.iter().any(|x| x.eq_ignore_ascii_case(&fact.bug_id)) {
            validated_ids.push(fact.bug_id.clone());
        }
    }

    if admission.archive_requirement.requires_archive() && validated_ids.is_empty() {
        let need_desc = match admission.archive_requirement {
            ArchiveRequirement::ActiveBug => "同项目有效未关闭的 Bug（BUG-...）",
            ArchiveRequirement::ActiveFeature => "同项目有效未关闭的 Feature（FEAT-...）",
            ArchiveRequirement::ActiveBugOrFeature => "同项目有效未关闭的 Bug 或 Feature（BUG-... / FEAT-...）",
            ArchiveRequirement::None => unreachable!(),
        };
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "派发契约拒绝：工程类型 `{}` 派发必须关联{need_desc}（仅 simple / fast / search / discussion 免档案）。",
                admission.wire_name
            ),
        ));
    }

    Ok(validated_ids)
}

pub enum SwarmRedelivery<'a> {
    Received,
    EnsureQueued,
    FinishSteer { directive: &'a str, handed_off: bool },
}

/// A task.input proves receipt only. A later lifecycle transition supersedes
/// the interrupted wakeup, so a retry must never replay an old stop or steer.
pub fn resolve_swarm_redelivery<'a>(
    events: &'a [ha_types::JournalEntry],
    id: &str,
    status: TaskStatus,
) -> Result<SwarmRedelivery<'a>, String> {
    let index = events.iter().rposition(|e| {
        e.kind == "task.input" && e.data.get("deliveryEventId").and_then(|v| v.as_str()) == Some(id)
    }).ok_or_else(|| format!("未找到已接收事件 {id} 的任务输入记录"))?;
    let after = &events[index + 1..];
    if after.iter().any(|e| matches!(e.kind.as_str(),
        "task.queued" | "task.started" | "task.closed" | "task.finished" | "task.stopped"))
    {
        return Ok(SwarmRedelivery::Received);
    }
    let steer = events[..index].iter().rev().any(|e| {
        e.kind == "task.updated" && e.data.get("steerDeliveryEventId").and_then(|v| v.as_str()) == Some(id)
    });
    match (steer, status) {
        (true, _) => Ok(SwarmRedelivery::FinishSteer {
            directive: events[index].data.get("text").and_then(|v| v.as_str())
                .ok_or_else(|| format!("转向事件 {id} 缺少原始输入"))?,
            handed_off: after.iter().any(|e| e.kind == "task.handoff"),
        }),
        (false, TaskStatus::Created) => Ok(SwarmRedelivery::EnsureQueued),
        _ => Ok(SwarmRedelivery::Received),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmSendTaskAction {
    /// Target is running/waiting and `deliveryMode != "queue"`: steer immediately.
    SteerRunning,
    /// Target is running and `deliveryMode == "queue"`: append input & mark `pending_requeue`.
    QueueBehindActiveTurn,
    /// Target is `Created` or `Queued`: append optional input and ensure enqueued.
    AppendAndEnsureQueued,
    /// Target is `IdleYielded` (`status == Succeeded && stage != Some(Closed)`): reopen & enqueue.
    ReopenIdleYielded,
    /// Target is `Stopped` / `Failed` / `ClosedStopped` and caller holds manager authority: reopen & enqueue.
    ReopenTerminalByManager,
    /// Target is paused/blocked live state and `wake == true`: resume via `TaskOp::Resume`.
    ResumeLive,
    /// `wake == false` on a non-closed live/paused task: append input without waking.
    RecordInputOnly,
}

/// Reject direct cross-project access to an internal task role before inspecting its lifecycle.
/// Cross-project callers can address only the target project's Explicit entry point.
pub fn validate_swarm_send_task_scope(
    caller_holder: &str,
    target: &TaskSnapshot,
) -> Result<(), String> {
    let caller = parse_canonical_agent_key(caller_holder)
        .map_err(|e| format_agent_error(AgentErrorCode::InvalidInput, &e.to_string()))?;
    let agent = target
        .agent_key
        .as_deref()
        .or(target.current_owner.as_deref())
        .ok_or_else(|| format_agent_error(AgentErrorCode::InvalidInput, "任务缺少接收方"))?;
    let receiver = parse_canonical_agent_key(agent)
        .map_err(|e| format_agent_error(AgentErrorCode::InvalidInput, &e.to_string()))?;
    let cross_project = caller.project_id != receiver.project_id
        || target
            .project_id
            .as_deref()
            .is_some_and(|p| canonical_project_id(p) != caller.project_id);
    let route = super::evaluate_comm_send_route(cross_project, receiver.role, false);
    if route.disposition == super::CommSendTargetDisposition::DenyCrossProjectImplicit {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目协作必须由目标项目 Explicit 接收，拒绝直接访问任务 {}。",
                target.task_id
            ),
        ));
    }
    Ok(())
}

/// Pure pre-write admission check for `swarm.send(taskId=...)` (shared with Direction B's
/// `dispatch/escalation_comm.rs`).
///
/// Guarantees ZERO `task.input` write side effects when a send/wake request is illegal:
/// - Rejects closed/terminal targets when caller lacks manager/parent/creator authority.
/// - Rejects `ClosedSucceeded` (`stage == Some(Closed) && status == Succeeded`) even for managers
///   while allowing `IdleYielded` (`status == Succeeded && stage != Some(Closed)`).
/// - Rejects steering/queueing a running task when message text is empty.
/// - Rejects mutating `task.input` directly onto a task actively awaiting human/agent approval
///   in `"queue"` mode so `pending_approval` is never silently wiped.
pub fn evaluate_swarm_send_task_admission(
    caller_holder: &str,
    caller_task_id: &str,
    target_snap: &TaskSnapshot,
    delivery_mode: Option<&str>,
    has_non_empty_message: bool,
    wake: bool,
) -> Result<SwarmSendTaskAction, String> {
    validate_swarm_send_task_scope(caller_holder, target_snap)?;
    let caller_role = ConsoleAgentRole::from_agent_key(caller_holder);
    let caller_can_force = lookup_role_scope_and_tool(resolve_role_profile_id(
        caller_role,
        None,
        false,
        false,
    ))
    .can_force_reopen_or_resume;
    let is_manager = caller_can_force
        || target_snap.parent_task_id.as_deref() == Some(caller_task_id)
        || target_snap.creator_id.as_deref() == Some(caller_holder);

    if target_snap.archived && !is_manager {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!("任务 {} 已归档，当前角色无权向已归档任务写入指令或唤醒。", target_snap.task_id),
        ));
    }

    let is_closed_stage = target_snap.stage == Some(TaskStage::Closed);
    let is_idle_yielded = !target_snap.archived
        && !is_closed_stage
        && target_snap.status == TaskStatus::Succeeded;

    if is_closed_stage && target_snap.status == TaskStatus::Succeeded {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!("任务 {} 已正式验收结案（ClosedSucceeded），禁止追加输入或重开。", target_snap.task_id),
        ));
    }

    if (is_closed_stage || matches!(target_snap.status, TaskStatus::Failed | TaskStatus::Stopped))
        && !is_manager
    {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!("已关闭或终态任务不可由非负责人恢复或改写：{}", target_snap.task_id),
        ));
    }

    let mode_norm = delivery_mode.map(|s| s.trim().to_ascii_lowercase());
    if matches!(target_snap.status, TaskStatus::Running | TaskStatus::Waiting)
        && target_snap.task_id != caller_task_id
    {
        if !has_non_empty_message {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "swarm.send 向运行中/等待中 taskId 发送转向或排队指令时必须提供非空 message。",
            ));
        }
        if mode_norm.as_deref() == Some("queue") {
            if target_snap.status == TaskStatus::Waiting
                && target_snap.pending_approval.is_some()
            {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "任务 {} 当前正在等待明确审批/提问回复，禁止以 queue 模式直接覆写 task.input 清空待决问题。",
                        target_snap.task_id
                    ),
                ));
            }
            return Ok(SwarmSendTaskAction::QueueBehindActiveTurn);
        }
        return Ok(SwarmSendTaskAction::SteerRunning);
    }

    if matches!(target_snap.status, TaskStatus::Created | TaskStatus::Queued) && !is_closed_stage && !target_snap.archived {
        return Ok(SwarmSendTaskAction::AppendAndEnsureQueued);
    }

    if !wake {
        if is_closed_stage || target_snap.archived {
            return Err(format_agent_error(
                AgentErrorCode::TaskTerminalMutationForbidden,
                &format!("已关闭或已归档任务 {} 在 wake=false 时禁止写入未消费 task.input。", target_snap.task_id),
            ));
        }
        return Ok(SwarmSendTaskAction::RecordInputOnly);
    }

    if is_idle_yielded {
        return Ok(SwarmSendTaskAction::ReopenIdleYielded);
    }
    if is_closed_stage || matches!(target_snap.status, TaskStatus::Failed | TaskStatus::Stopped) {
        return Ok(SwarmSendTaskAction::ReopenTerminalByManager);
    }
    Ok(SwarmSendTaskAction::ResumeLive)
}

/// Builds a deterministic structural delivery event identity (zero prose text / zero prose hashing)
/// for collaboration deliveries, ticket settlement callbacks (`event_seq_or_id = ticket_event.seq`),
/// child returns, and inbox relays. Aligned 1-to-1 with Direction B producers.
pub fn build_collab_delivery_event_id(
    channel: &str,
    sender: &str,
    source_id: &str,
    event_seq_or_id: &str,
) -> String {
    let ch = channel.trim();
    let snd = if sender.trim().is_empty() { "-" } else { sender.trim() };
    let src = if source_id.trim().is_empty() { "-" } else { source_id.trim() };
    let eid = if event_seq_or_id.trim().is_empty() {
        "0"
    } else {
        event_seq_or_id.trim()
    };
    format!("ev:{ch}:{snd}:{src}:{eid}")
}

/// Resolves a stable, content-independent delivery event identity for asynchronous collaboration
/// and lifecycle wakeup events (zero `directive` text hashing, zero history-window dependence):
/// - Because Tickets (`TicketOp::Reopen`) and Tasks (`TaskOp::Reopen`) legally support multiple
///   independent settlement/handoff rounds on the same `(source_task_id, target_id)`, `(source_task_id, target_id)`
///   is NOT a lifetime singleton and MUST NOT be synthesized into a deduplication key.
/// - Deduplication relies strictly on producer-supplied per-emission event identity (`explicit_delivery_id`,
///   such as `build_collab_delivery_event_id("ticket_wakeup", actor, ticket_id, &seq.to_string())`).
pub fn resolve_collab_delivery_event_id(
    explicit_delivery_id: Option<&str>,
    _input_source: &str,
    _dispatch_purpose: Option<&DispatchPurpose>,
) -> Option<String> {
    let id = explicit_delivery_id.map(str::trim).filter(|s| !s.is_empty())?;
    if id.starts_with("ev:") || id.starts_with("event:") {
        Some(id.to_string())
    } else {
        Some(format!("event:{id}"))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DispatchResponseRow {
    pub caller_role: ConsoleAgentRole,
    pub next_action_hint: Option<&'static str>,
}

const EXPLICIT_CEO_NEXT_ACTION_HINT: &str = "已将执行责任移交唯一接收方，下游完成后会自动唤醒并交回结果。如当前无其他立即可处理事项，可直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 让出推理槽位进入礼让待命状态。";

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
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::TechMaster,
        next_action_hint: None,
    },
];

pub fn dispatch_next_action_hint(caller_role: ConsoleAgentRole) -> Option<&'static str> {
    appsdk_table_engine::find_rule(DISPATCH_RESPONSE_TABLE, |r| r.caller_role == caller_role).expect("unique table rule")
        .and_then(|r| r.next_action_hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_table_enforces_contract_3_and_ablates_fuzzy_or_synonym_fallbacks() {
        for task_kind in [
            TaskKind::Simple,
            TaskKind::Fast,
            TaskKind::Search,
            TaskKind::Debug,
            TaskKind::Coding,
            TaskKind::Work,
        ] {
            let defaults = appsdk_table_engine::decide(&(SWARM_DISPATCH_ADMISSION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::All, |__r| { let row = *__r; {
                row.task_kind == task_kind && row.default_for_task_kind
            } }, |__r| Ok(*__r)).unwrap_or_default().into_iter();
            assert_eq!(
                defaults.count(),
                1,
                "{task_kind:?} must have one default admission row"
            );
            assert_eq!(lookup_admission_by_task_kind(task_kind).task_kind, task_kind);
        }

        // Lightweight kinds require zero archive
        for k in ["simple", "fast", "search", "discussion"] {
            let row = evaluate_dispatch_kind_admission(Some(k), None, None, None, None)
                .expect("lightweight kind must be admitted");
            assert!(!row.archive_requirement.requires_archive());
        }
        // Engineering kinds default to optional archive association and conditional review
        for k in ["bug", "debug", "feature", "dev", "work", "coding"] {
            let row = evaluate_dispatch_kind_admission(Some(k), None, None, None, None)
                .expect("engineering kind must parse");
            assert!(!row.archive_requirement.requires_archive());
            assert_eq!(
                row.review_policy,
                DispatchReviewPolicy::RequiredOnEngineeringDelivery
            );
        }
        // Missing top-level kind defaults to work; fuzzy "task" and legacy synonyms MUST fail closed
        let defaulted = evaluate_dispatch_kind_admission(None, None, None, None, None)
            .expect("missing taskKind must default to work");
        assert_eq!(defaulted.task_kind, TaskKind::Work);
        assert!(evaluate_dispatch_kind_admission(Some("task"), None, None, None, None).is_err());
        assert!(evaluate_dispatch_kind_admission(Some("unknown"), None, None, None, None).is_err());
        assert_eq!(resolve_gate_tier_task_kind(Some("small")), None);
        assert_eq!(resolve_gate_tier_task_kind(Some("fast")), Some(TaskKind::Fast));

        // Strict role parsing rejects synonym fallbacks ("implementer", "leader") and unknown roles
        assert!(parse_swarm_spawn_role_strict(Some("implementer")).is_err());
        assert!(parse_swarm_spawn_role_strict(Some("leader")).is_err());
        assert!(parse_swarm_spawn_role_strict(Some("bogus")).is_err());
        assert_eq!(
            parse_swarm_spawn_role_strict(Some("worker")).unwrap(),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))
        );
    }

    #[test]
    fn role_topology_enforces_explicit_handoff_only_and_implicit_sole_swarm_leader() {
        // Explicit redundant role on same-project handoff still routes directly to p1:implicit leader
        for role in [None, Some("worker"), Some("lead")] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:explicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    role,
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id: "p1".into(),
                    implicit_leader_key: "p1:implicit".into(),
                }
            );
        }

        // Implicit spawning nested lead -> rejected; spawning worker/reviewer -> allowed
        assert!(evaluate_swarm_role_and_target_admission(
            "p1:implicit",
            None,
            false,
            Some("p1"),
            None,
            Some("lead"),
        )
        .is_err());
        assert_eq!(
            evaluate_swarm_role_and_target_admission(
                "p1:implicit",
                None,
                false,
                Some("p1"),
                None,
                Some("reviewer"),
            )
            .unwrap(),
            SwarmTopologyRoute::SameProjectSpawnSubagent {
                project_id: "p1".into(),
                assignee_agent_key: "p1:implicit".into(),
                subagent_role: SubagentRole::Reviewer,
            }
        );

        // Cross-project: CEO -> p2:implicit rejected; CEO -> p2:explicit allowed
        assert!(evaluate_swarm_role_and_target_admission(
            "global:ceo",
            None,
            false,
            Some("global"),
            Some("p2:implicit"),
            None,
        )
        .is_err());
        assert_eq!(
            evaluate_swarm_role_and_target_admission(
                "global:ceo",
                None,
                false,
                Some("global"),
                Some("p2:explicit"),
                None,
            )
            .unwrap(),
            SwarmTopologyRoute::CrossProjectToTargetExplicit {
                target_project_id: "p2".into(),
                target_explicit_key: "p2:explicit".into(),
            }
        );
    }

    #[test]
    fn collab_delivery_event_id_uses_stable_event_identity_never_directive_hash() {
        assert_eq!(
            resolve_collab_delivery_event_id(Some("evt-101"), "comm_send", None).as_deref(),
            Some("event:evt-101")
        );
        assert_ne!(
            resolve_collab_delivery_event_id(Some("evt-101"), "comm_send", None),
            resolve_collab_delivery_event_id(Some("evt-102"), "comm_send", None)
        );
        assert_eq!(
            resolve_collab_delivery_event_id(None, "comm_send", None),
            None,
            "unkeyed collaboration deliveries must never hash directive text or conflate distinct events"
        );
        let dp = DispatchPurpose {
            kind: DispatchPurposeKind::WakeupRelay,
            source_task_id: Some("task-src-1".into()),
            target_id: Some("tkt-1".into()),
            scope_ids: Vec::new(),
        };
        assert_eq!(
            resolve_collab_delivery_event_id(None, "ticket_wakeup", Some(&dp)),
            None,
            "WakeupRelay without producer event sequence MUST NOT conflate multi-round reopens on (source_task_id, target_id)"
        );
        let ev1 = build_collab_delivery_event_id("ticket_wakeup", "p2:explicit", "tkt-1", "10");
        let ev2 = build_collab_delivery_event_id("ticket_wakeup", "p2:explicit", "tkt-1", "25");
        assert_eq!(
            resolve_collab_delivery_event_id(Some(&ev1), "ticket_wakeup", Some(&dp)).as_deref(),
            Some("ev:ticket_wakeup:p2:explicit:tkt-1:10")
        );
        assert_ne!(
            resolve_collab_delivery_event_id(Some(&ev1), "ticket_wakeup", Some(&dp)),
            resolve_collab_delivery_event_id(Some(&ev2), "ticket_wakeup", Some(&dp))
        );
    }

    #[test]
    fn dispatch_plan_tables_are_exhaustive_and_unique_via_appsdk_table_engine() {
        let scopes = [
            DispatchScopeKind::CrossProjectToExplicit,
            DispatchScopeKind::SameProjectToImplicitLeader,
            DispatchScopeKind::SameProjectReadonlySubagent,
            DispatchScopeKind::SameProjectWorkerSubagent,
        ];
        let modes = [
            DispatchDeliveryMode::Parallel,
            DispatchDeliveryMode::Queue,
            DispatchDeliveryMode::Steer,
        ];
        for scope in scopes {
            for mode in modes {
                for has_explicit_bug_ids in [false, true] {
                    for has_explicit_ticket in [false, true] {
                        for has_inheritable_parent_ticket in [false, true] {
                            for has_explicit_worktree_cwd in [false, true] {
                                for has_parent_worktree_cwd in [false, true] {
                                    for has_requested_write_scope in [false, true] {
                                        for role_has_configured_provider in [false, true] {
                                            for has_explicit_provider_id in [false, true] {
                                                for has_live_steer_target in [false, true] {
                                                    for deferred in [false, true] {
                                                        for has_reusable_implicit_for_ticket in [false, true] {
                                                            for has_dependencies in [false, true] {
                                                                for caller_is_shared_main_session in [false, true] {
                                                                    let facts = TaskCreateDispatchFacts {
                                                                        scope,
                                                                        caller_is_shared_main_session,
                                                                        task_kind_source: TaskKindSource::ExplicitTaskKind,
                                                                        delivery_mode: mode,
                                                                        has_explicit_bug_ids,
                                                                        has_explicit_ticket,
                                                                        has_inheritable_parent_ticket,
                                                                        has_explicit_worktree_cwd,
                                                                        has_parent_worktree_cwd,
                                                                        has_requested_write_scope,
                                                                        role_has_configured_provider,
                                                                        has_explicit_provider_id,
                                                                        has_live_steer_target,
                                                                        deferred,
                                                                        has_reusable_implicit_for_ticket,
                                                                        has_dependencies,
                                                                    };
                                                                    let plan = evaluate_task_create_dispatch_plan(facts)
                                                                        .unwrap_or_else(|e| panic!("facts {facts:?} failed: {e}"));
                                                                    if scope == DispatchScopeKind::SameProjectToImplicitLeader {
                                                                        let expected_parent = if caller_is_shared_main_session {
                                                                            ParentBindingPolicy::DetachedPeerFromSharedSession
                                                                        } else {
                                                                            ParentBindingPolicy::BindSameProjectParent
                                                                        };
                                                                        assert_eq!(plan.parent_binding, expected_parent);
                                                                    }
                                                                    if scope == DispatchScopeKind::CrossProjectToExplicit {
                                                                        assert!(
                                                                            matches!(
                                                                                plan.dependency_policy,
                                                                                DependencyPolicy::PreserveExplicit
                                                                                    | DependencyPolicy::PreserveAndAppendQueueOrder
                                                                            ),
                                                                            "cross-project delegation must preserve dependencies"
                                                                        );
                                                                    }
                                                                    if scope == DispatchScopeKind::SameProjectWorkerSubagent
                                                                        && !has_explicit_worktree_cwd
                                                                        && has_parent_worktree_cwd
                                                                    {
                                                                        assert_eq!(plan.workspace_source, WorkspaceSource::InheritParentWorktree);
                                                                        assert_eq!(plan.write_scope_policy, WriteScopePolicy::KeepSoftHint);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn task_kind_source_table_rejects_parent_vs_explicit_and_gate_tier_conflicts() {
        // Worker under Debug parent passing another engineering kind ("feature") or lightweight ("search")
        // is internally managed and inherits parent's TaskKind rather than rejecting the model call.
        for raw_kind in ["feature", "search"] {
            let worker_inherited = evaluate_dispatch_kind_admission_with_source(
                Some(raw_kind),
                None,
                Some(SubagentRole::Worker),
                Some(TaskKind::Debug),
                None,
            )
            .expect("worker subtask taskKind under engineering parent must resolve internally");
            assert_eq!(worker_inherited.source, TaskKindSource::ParentTaskKind);
            assert_eq!(worker_inherited.admission.task_kind, TaskKind::Debug);
        }

        // Worker under Fast parent with explicit engineering "debug" -> privilege escalation MUST still fail closed
        let coupling_conflict = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            None,
            Some(SubagentRole::Worker),
            Some(TaskKind::Fast),
            None,
        );
        assert!(coupling_conflict.is_err());
        assert!(coupling_conflict.unwrap_err().contains("三层类别耦合拒绝"));

        // Read-only Reviewer/Auditor passing any valid taskKind under engineering parent
        // resolves internally to Search via SubagentRoleDefault instead of rejecting.
        let reviewer_managed = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            None,
            Some(SubagentRole::Reviewer),
            Some(TaskKind::Debug),
            None,
        )
        .expect("readonly reviewer taskKind must resolve internally to Search");
        assert_eq!(reviewer_managed.source, TaskKindSource::SubagentRoleDefault);
        assert_eq!(reviewer_managed.admission.task_kind, TaskKind::Search);

        let auditor_managed = evaluate_dispatch_kind_admission_with_source(
            Some("feature"),
            None,
            Some(SubagentRole::Auditor),
            Some(TaskKind::Coding),
            None,
        )
        .expect("readonly auditor taskKind must resolve internally to Search");
        assert_eq!(auditor_managed.source, TaskKindSource::SubagentRoleDefault);
        assert_eq!(auditor_managed.admission.task_kind, TaskKind::Search);

        // Legacy/removed role "planner" must fail closed rather than defaulting silently.
        assert!(parse_swarm_spawn_role_strict(Some("planner")).is_err());

        // Matching explicit kind on Worker ("bug" -> TaskKind::Debug matches parent Debug) -> allowed
        let matching = evaluate_dispatch_kind_admission_with_source(
            Some("bug"),
            None,
            Some(SubagentRole::Worker),
            Some(TaskKind::Debug),
            None,
        )
        .expect("matching explicit taskKind must succeed");
        assert_eq!(matching.source, TaskKindSource::ExplicitTaskKind);
        assert_eq!(matching.admission.task_kind, TaskKind::Debug);

        // Explicit taskKind takes precedence over legacy gateTier alias without conflict error
        let gt_precedence = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            Some("fast"),
            None,
            None,
            None,
        )
        .expect("taskKind must override legacy gateTier alias");
        assert_eq!(gt_precedence.source, TaskKindSource::ExplicitTaskKind);
        assert_eq!(gt_precedence.admission.task_kind, TaskKind::Debug);

        // Same-project Bug and Feature archives both satisfy engineering kinds
        let eng_adm = lookup_admission_by_task_kind(TaskKind::Debug);
        let feat_ok = validate_dispatch_archive_facts(
            "p1",
            eng_adm,
            &[DispatchBugFact {
                bug_id: "FEAT-p1-1".into(),
                project_id: "p1".into(),
                kind: BugKind::Feature,
                is_closed_like: false,
            }],
            &[],
        )
        .expect("same-project Feature archive must satisfy debug/bug dispatch");
        assert_eq!(feat_ok, vec!["FEAT-p1-1".to_string()]);
    }

    #[test]
    fn dispatch_plan_tables_explicitly_reject_ambiguous_rule_conflicts() {
        let mut conflicting_kind_rules = TASK_KIND_SOURCE_TABLE.to_vec();
        conflicting_kind_rules.push(TASK_KIND_SOURCE_TABLE[1]);
        let kind_err = evaluate_dispatch_kind_admission_with_source_using_table(
            Some("fast"),
            None,
            None,
            None,
            None,
            &conflicting_kind_rules,
        )
        .unwrap_err();
        assert!(
            kind_err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting TASK_KIND_SOURCE_TABLE rows must return explicit ambiguity error: {kind_err}"
        );

        let mut conflicting_dep_rules = DEPENDENCY_POLICY_TABLE.to_vec();
        conflicting_dep_rules.push(DependencyPolicyRule {
            scope: Some(DispatchScopeKind::CrossProjectToExplicit),
            delivery_mode: DispatchDeliveryMode::Parallel,
            policy: DependencyPolicy::PreserveAndAppendQueueOrder,
        });
        let tables = TaskCreateDispatchTables {
            dependency_rules: &conflicting_dep_rules,
            ..Default::default()
        };
        let facts = TaskCreateDispatchFacts {
            scope: DispatchScopeKind::CrossProjectToExplicit,
            caller_is_shared_main_session: false,
            task_kind_source: TaskKindSource::ExplicitTaskKind,
            delivery_mode: DispatchDeliveryMode::Parallel,
            has_explicit_bug_ids: false,
            has_explicit_ticket: false,
            has_inheritable_parent_ticket: false,
            has_explicit_worktree_cwd: false,
            has_parent_worktree_cwd: false,
            has_requested_write_scope: false,
            role_has_configured_provider: false,
            has_explicit_provider_id: false,
            has_live_steer_target: false,
            deferred: false,
            has_reusable_implicit_for_ticket: false,
            has_dependencies: true,
        };
        let plan_err = evaluate_task_create_dispatch_plan_with_tables(facts, &tables).unwrap_err();
        assert!(
            plan_err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting DEPENDENCY_POLICY_TABLE rows must be explicitly rejected: {plan_err}"
        );
    }

    #[test]
    fn bug_2026_1220_explicit_and_ceo_reject_same_project_reviewer_and_auditor_no_lead_downgrade() {
        for (caller, proj) in [("p1:explicit", "p1"), ("global:ceo", "global")] {
            for role in ["reviewer", "auditor"] {
                let err = evaluate_swarm_role_and_target_admission(
                    caller,
                    None,
                    false,
                    Some(proj),
                    None,
                    Some(role),
                )
                .unwrap_err();
                assert!(
                    err.contains("swarm.send"),
                    "caller={caller} role={role} must fail closed and guide to swarm.send: {err}"
                );
                assert!(
                    err.contains("禁止直接指定内部只读角色"),
                    "caller={caller} role={role} must explain rejection reason: {err}"
                );
            }
        }

        // Backward-compatible Explicit handoff roles remain unchanged
        for role in [None, Some("lead"), Some("worker")] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:explicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    role,
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id: "p1".into(),
                    implicit_leader_key: "p1:implicit".into(),
                }
            );
        }

        // Implicit Lead can still spawn reviewer and auditor subagents
        for (raw, expected) in [
            ("reviewer", SubagentRole::Reviewer),
            ("auditor", SubagentRole::Auditor),
            ("worker", SubagentRole::Worker),
        ] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:implicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    Some(raw),
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectSpawnSubagent {
                    project_id: "p1".into(),
                    assignee_agent_key: "p1:implicit".into(),
                    subagent_role: expected,
                }
            );
        }

        // Verify SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE is disjoint & exhaustive
        let classes = [
            SameProjectSwarmCallerClass::ExplicitOrCeo,
            SameProjectSwarmCallerClass::Implicit,
            SameProjectSwarmCallerClass::Other,
        ];
        let roles = [
            None,
            Some(RequestedSwarmRole::Lead),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Worker)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor)),
        ];
        for caller_class in classes {
            for requested_role in roles {
                let matched = appsdk_table_engine::find_rule(
                    SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE,
                    |r| {
                        r.caller_class == caller_class
                            && r.requested_role
                                .is_none_or(|expected| expected == requested_role)
                    },
                )
                .expect("SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE rules must be disjoint");
                assert!(
                    matched.is_some(),
                    "SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE missing rule for ({caller_class:?}, {requested_role:?})"
                );
            }
        }
    }
}
