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
use routecodex_v3_fsm::select;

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
];

pub fn lookup_dispatch_purpose_policy(kind: DispatchPurposeKind) -> &'static DispatchPurposePolicyRow {
    select(&DISPATCH_PURPOSE_POLICY_TABLE, |r| r.kind == kind)
        .expect("DISPATCH_PURPOSE_POLICY_TABLE must cover all DispatchPurposeKind variants")
}

/// Single-source maximum task derivation depth (`parent -> child` hops).
pub const MAX_TASK_DERIVATION_DEPTH: usize = 5;

/// Single-source maximum concurrent active child tasks allowed under one parent task.
pub const MAX_ACTIVE_CHILDREN_PER_TASK: usize = 32;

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
    select(&SUBAGENT_ROLE_DISPATCH_TABLE, |r| r.role == role)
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

// Nonstandard field mapping: scripts/generate-dispatch-mapping.py -> .tables/modules/swarm-dispatch-admission.md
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
        archive_requirement: ArchiveRequirement::ActiveBug,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Debug,
        wire_name: "debug",
        task_kind: TaskKind::Debug,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::ActiveBug,
        review_policy: DispatchReviewPolicy::RequiredAlways,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Feature,
        wire_name: "feature",
        task_kind: TaskKind::Coding,
        default_for_task_kind: false,
        archive_requirement: ArchiveRequirement::ActiveFeature,
        review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Dev,
        wire_name: "dev",
        task_kind: TaskKind::Coding,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::ActiveBugOrFeature,
        review_policy: DispatchReviewPolicy::RequiredAlways,
    },
    SwarmDispatchAdmissionRow {
        canonical_kind: CanonicalDispatchKind::Work,
        wire_name: "work",
        task_kind: TaskKind::Work,
        default_for_task_kind: true,
        archive_requirement: ArchiveRequirement::ActiveBugOrFeature,
        review_policy: DispatchReviewPolicy::RequiredAlways,
    },
];

pub fn lookup_admission_by_wire_kind(raw: &str) -> Option<&'static SwarmDispatchAdmissionRow> {
    let norm = raw.trim().to_ascii_lowercase();
    // Note: `TaskKind::Coding` serializes as `"coding"` in `ha-types`, so `"coding"` is the
    // exact serde representation of `Dev` (`TaskKind::Coding`), while fuzzy `"task"` and
    // legacy gate-tier synonyms (`"small"`, `"minor"`, `"light"`) are strictly rejected.
    let key = if norm == "coding" { "dev" } else { norm.as_str() };
    select(&SWARM_DISPATCH_ADMISSION_TABLE, |row| row.wire_name == key)
}

pub fn lookup_admission_by_task_kind(task_kind: TaskKind) -> &'static SwarmDispatchAdmissionRow {
    select(&SWARM_DISPATCH_ADMISSION_TABLE, |row| {
        row.task_kind == task_kind && row.default_for_task_kind
    })
    .expect("SWARM_DISPATCH_ADMISSION_TABLE must cover all TaskKind variants")
}

/// Canonical fast/simple gate-tier lookup (legacy `"small" | "minor" | "light"` synonym fallbacks ablated).
pub fn resolve_gate_tier_task_kind(raw_gate_tier: Option<&str>) -> Option<TaskKind> {
    let key = raw_gate_tier?.trim();
    if key.is_empty() {
        return None;
    }
    match key.to_ascii_lowercase().as_str() {
        "fast" => Some(TaskKind::Fast),
        "simple" => Some(TaskKind::Simple),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct TaskKindDispatchRow {
    pub task_kind: TaskKind,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub kind_label: &'static str,
}

/// Pure projection from `SWARM_DISPATCH_ADMISSION_TABLE` enforcing Contract 3.
pub fn lookup_task_kind_dispatch(task_kind: TaskKind) -> TaskKindDispatchRow {
    let row = lookup_admission_by_task_kind(task_kind);
    TaskKindDispatchRow {
        task_kind,
        require_bug_ids: row.archive_requirement.requires_archive(),
        expected_bug_kind: row.archive_requirement.expected_single_bug_kind(),
        kind_label: row.wire_name,
    }
}

/// Evaluates dispatch kind classification strictly per Contract 3:
/// - Explicit fuzzy `"task"` or any unknown `kind` / `taskKind` string is ALWAYS rejected fail-closed.
/// - Top-level dispatch (`subagent_role == None`) MUST specify an explicit `taskKind` / `kind`
///   (unless reusing an already-validated active Ticket whose `kind` is an explicit non-fuzzy kind).
/// - Internal subtasks (`Planner`, `Worker`, `Reviewer`, `Auditor`) inherit parent's `TaskKind`
///   (or read-only specialist `TaskKind::Search`) when `taskKind` is omitted.
pub fn evaluate_dispatch_kind_admission(
    raw_task_kind: Option<&str>,
    raw_gate_tier: Option<&str>,
    subagent_role: Option<SubagentRole>,
    inherited_parent_kind: Option<TaskKind>,
    bound_active_ticket_kind: Option<&str>,
) -> Result<&'static SwarmDispatchAdmissionRow, String> {
    if let Some(gt) = raw_gate_tier.map(str::trim).filter(|s| !s.is_empty()) {
        if resolve_gate_tier_task_kind(Some(gt)).is_none() && lookup_admission_by_wire_kind(gt).is_none() {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发准入拒绝：未知的 gateTier `{gt}`（仅支持标准类型 simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                ),
            ));
        }
    }
    let effective_raw = raw_task_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| raw_gate_tier.map(str::trim).filter(|s| !s.is_empty()));

    if let Some(raw) = effective_raw {
        if raw.eq_ignore_ascii_case("task") {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "派发准入拒绝：严禁使用模糊类型 `task`；请明确指定 `simple` / `fast` / `search` / `discussion`（轻量免挂单）或 `bug` / `debug` / `feature` / `dev` / `work`（工程类须关联有效业务档案）。",
            ));
        }
        return lookup_admission_by_wire_kind(raw).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发准入拒绝：未知的任务类型 `{raw}`；仅支持 `simple` / `fast` / `search` / `discussion` / `bug` / `debug` / `feature` / `dev` / `work`。"
                ),
            )
        });
    }

    // `taskKind` omitted:
    if let Some(sub_role) = subagent_role {
        if let Some(default_ro_kind) = lookup_subagent_role_dispatch(sub_role)
            .and_then(|r| r.default_task_kind)
        {
            return Ok(lookup_admission_by_task_kind(default_ro_kind));
        }
        if let Some(parent_kind) = inherited_parent_kind {
            return Ok(lookup_admission_by_task_kind(parent_kind));
        }
        if let Some(tkt_kind) = bound_active_ticket_kind
            .map(str::trim)
            .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("task"))
        {
            if let Some(row) = lookup_admission_by_wire_kind(tkt_kind) {
                return Ok(row);
            }
        }
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "派发准入拒绝：Worker 子任务未指定 `taskKind` 且父任务不存在有效类型关联，拒绝无类型裸派发。",
        ));
    }

    // Top-level dispatch (`subagent_role == None`) with omitted `taskKind`:
    if let Some(tkt_kind) = bound_active_ticket_kind
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("task"))
    {
        if let Some(row) = lookup_admission_by_wire_kind(tkt_kind) {
            return Ok(row);
        }
    }

    Err(format_agent_error(
        AgentErrorCode::InvalidInput,
        "派发准入拒绝：顶层派发严禁省略 `taskKind`；请明确指定 `simple` / `fast` / `search` / `discussion` 或工程类型 `bug` / `debug` / `feature` / `dev` / `work`。",
    ))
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
        "planner" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Planner))),
        "reviewer" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))),
        "auditor" => Ok(Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor))),
        other => Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "派发准入拒绝：非法或已废止的 Swarm 角色 `{other}`（仅允许 `lead` / `worker` / `planner` / `reviewer` / `auditor`，禁止同义词静默回退）。"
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
    /// Internal Swarm fan-out: `Implicit` Swarm Leader spawns leaf `Planner` / `Worker` / `Reviewer` / `Auditor`
    /// subtasks (0 subtickets minted, inheriting parent's business archive).
    SameProjectSpawnSubagent {
        project_id: String,
        assignee_agent_key: String,
        subagent_role: SubagentRole,
    },
}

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
    if matches!(
        caller_profile,
        RoleProfileId::Worker
            | RoleProfileId::Planner
            | RoleProfileId::Reviewer
            | RoleProfileId::AuditorRole
            | RoleProfileId::AuditorSubagent
            | RoleProfileId::Memory
            | RoleProfileId::Patrol
            | RoleProfileId::DesignAuthor
            | RoleProfileId::DesignReadOnly
    ) {
        return Err(format_agent_error(
            AgentErrorCode::RoleToolNotAllowed,
            "叶子执行者边界红线：worker / planner / reviewer / auditor / memory / patrol 严禁调用 swarm.spawn / task.create 继续向下派生任务。请直接完成本职工作并通过 turn.end 交回上级。",
        ));
    }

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
                "跨项目封装红线：跨项目委托只能交由目标项目 Explicit 接单分诊，禁止跨项目直接指定内部 worker / planner / reviewer / auditor 子角色。",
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
    match caller_profile {
        RoleProfileId::Explicit | RoleProfileId::Ceo => {
            if let Some(RequestedSwarmRole::Subagent(sub)) = requested_role {
                return Err(format_agent_error(
                    AgentErrorCode::RoleToolNotAllowed,
                    &format!(
                        "唯一执行负责人红线：Explicit / CEO 只负责意图分类与执行移交，严禁直接编排 `{sub:?}` 子任务；请省略 role（或传 role=\"lead\"）将工程任务整体移交给本项目唯一 Swarm Leader（{}），由 Implicit 按需编排 Planner / Worker / Reviewer。",
                        default_implicit_agent_for_project(&effective_proj)
                    ),
                ));
            }
            if let Some(ref tc) = target_canonical {
                if !matches!(tc.role, ConsoleAgentRole::Implicit | ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo) {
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
        RoleProfileId::Implicit => {
            if requested_role == Some(RequestedSwarmRole::Lead) {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    "Swarm 拓扑深度限制：Implicit 已是当前工程任务唯一 Swarm Leader，严禁嵌套派生下级 `lead`（禁止 Lead -> Lead 套娃）；请直接派生 `worker` / `planner` / `reviewer` / `auditor` 子任务。",
                ));
            }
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
            let sub_role = match requested_role {
                Some(RequestedSwarmRole::Subagent(r)) => r,
                None => SubagentRole::Worker,
                Some(RequestedSwarmRole::Lead) => unreachable!("handled above"),
            };
            Ok(SwarmTopologyRoute::SameProjectSpawnSubagent {
                assignee_agent_key: agent_key_for_project(&effective_proj, ConsoleAgentRole::Implicit),
                project_id: effective_proj,
                subagent_role: sub_role,
            })
        }
        _ => unreachable!("leaf profiles rejected above"),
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
    let target_is_global = is_global_project(&canon_target);
    let mut validated_ids: Vec<String> = Vec::new();

    for fact in resolved_facts {
        let canon_bug_proj = canonical_project_id(&fact.project_id);
        let bug_is_global = is_global_project(&canon_bug_proj);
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
        if let Some(expected_kind) = admission.archive_requirement.expected_single_bug_kind() {
            if fact.kind != expected_kind {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "派发契约拒绝：档案类型错配——派发类型 `{}` 要求关联 `{}` 档案，但 `{}` 实际为 `{}`。",
                        admission.wire_name,
                        expected_kind.as_str(),
                        fact.bug_id,
                        fact.kind.as_str()
                    ),
                ));
            }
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
fn validate_swarm_send_task_scope(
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
        if is_closed_stage || target_snap.status.is_terminal() {
            return Err(format_agent_error(
                AgentErrorCode::TaskTerminalMutationForbidden,
                &format!("终态或礼让休眠任务 {} 在 wake=false 时禁止悬空写入未消费 task.input。", target_snap.task_id),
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
];

pub fn dispatch_next_action_hint(caller_role: ConsoleAgentRole) -> Option<&'static str> {
    select(&DISPATCH_RESPONSE_TABLE, |r| r.caller_role == caller_role)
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
            let defaults = routecodex_v3_fsm::matching(&SWARM_DISPATCH_ADMISSION_TABLE, |row| {
                row.task_kind == task_kind && row.default_for_task_kind
            });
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
        // Engineering kinds require matching open archive
        for k in ["bug", "debug", "feature", "dev", "work", "coding"] {
            let row = evaluate_dispatch_kind_admission(Some(k), None, None, None, None)
                .expect("engineering kind must parse");
            assert!(row.archive_requirement.requires_archive());
        }
        // Missing top-level kind, fuzzy "task", and legacy synonyms MUST fail closed
        assert!(evaluate_dispatch_kind_admission(None, None, None, None, None).is_err());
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
        // Explicit attempting to spawn Worker directly -> rejected
        assert!(evaluate_swarm_role_and_target_admission(
            "p1:explicit",
            None,
            false,
            Some("p1"),
            None,
            Some("worker"),
        )
        .is_err());

        // Explicit handoff with omitted role -> routes to p1:implicit leader
        assert_eq!(
            evaluate_swarm_role_and_target_admission(
                "p1:explicit",
                None,
                false,
                Some("p1"),
                None,
                None,
            )
            .unwrap(),
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                project_id: "p1".into(),
                implicit_leader_key: "p1:implicit".into(),
            }
        );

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
}
