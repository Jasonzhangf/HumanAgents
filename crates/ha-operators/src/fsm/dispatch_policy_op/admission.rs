use super::*;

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
    DispatchPurposePolicyRow {
        kind: DispatchPurposeKind::TechMasterRetrospective,
        requires_review_report: false,
        skip_error_ceo_report: true,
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
