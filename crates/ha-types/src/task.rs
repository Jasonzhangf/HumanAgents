use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use crate::{BlockedCapability, FileChangeRecord, ImageAttachment, KernelError};

/// Single source of truth for identifying `design:<session_id>[:<member_id>]` agent keys.
/// Generic runtime modules must call this helper or `TaskSnapshot::is_design_member()`
/// instead of hardcoding `starts_with("design:")`.
pub fn is_design_agent_key(key: &str) -> bool {
    key.starts_with("design:")
}

/// Typed semantic classification of a task's execution domain & lifecycle policy.
/// Replaces scattered `"design:"` prefix checks and Chinese title-prefix control flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskCategory {
    /// Normal user / project business task.
    #[default]
    Standard,
    /// Multi-model collaborative Design panelist turn (`design:<session_id>:<member_id>`).
    DesignMember,
    /// Independent deep audit task for Bug/Feature/Ticket review.
    DeepAudit,
    /// Post-task memory curation, reflection, or audit task.
    MemoryAudit,
    /// Framework startup diagnostic or lifecycle guard task.
    SystemDiagnostic,
    /// Provider failure closure or system alert notification task.
    SystemNotice,
    /// Message wakeup or inbox relay task.
    WakeupRelay,
}

/// Required lifecycle point for one `dependsOn` edge. Missing entries preserve legacy
/// successful-task dependency behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyRequirement {
    Submitted,
    Accepted,
    Verified,
    #[default]
    LegacySuccess,
}

// @table:protocols id=ha_types.task_category_alias object=TaskCategory direction=inbound
const TASK_CATEGORY_ALIAS_TABLE: &[(&str, TaskCategory)] = &[
    ("standard", TaskCategory::Standard),
    ("design_member", TaskCategory::DesignMember),
    ("designmember", TaskCategory::DesignMember),
    ("design", TaskCategory::DesignMember),
    ("deep_audit", TaskCategory::DeepAudit),
    ("deepaudit", TaskCategory::DeepAudit),
    ("memory_audit", TaskCategory::MemoryAudit),
    ("memoryaudit", TaskCategory::MemoryAudit),
    ("system_diagnostic", TaskCategory::SystemDiagnostic),
    ("systemdiagnostic", TaskCategory::SystemDiagnostic),
    ("system_notice", TaskCategory::SystemNotice),
    ("systemnotice", TaskCategory::SystemNotice),
    ("wakeup_relay", TaskCategory::WakeupRelay),
    ("wakeuprelay", TaskCategory::WakeupRelay),
];

impl TaskCategory {
    pub fn is_standard(&self) -> bool {
        matches!(self, Self::Standard)
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            TASK_CATEGORY_ALIAS_TABLE,
            raw,
            "TASK_CATEGORY_ALIAS_TABLE must have unique aliases",
        )
    }
}

/// Typed semantic purpose for framework-initiated dispatches.
/// Replaces all magic `creator_id` string prefixes (`framework-*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchPurposeKind {
    /// Framework-spawned reviewer evaluating a `PendingApproval` escalation.
    ApprovalReview,
    /// Framework-spawned reviewer evaluating a memory proposal.
    MemoryReview,
    /// Framework-spawned reconciler verifying/reconciling memory state.
    MemoryReconcile,
    /// Framework-spawned background memory curation / reflection audit.
    MemoryAudit,
    /// Cluster provider health monitor notification task to Active CEO.
    ProviderMonitor,
    /// Framework-initiated holder wakeup / stall relay task.
    WakeupRelay,
    /// Read-only Auditor task investigating dead-upstream blocked graph nodes.
    DeadUpstreamAudit,
    /// Explicit / CEO Stage-2 cleanup handoff spawned from a completed DeadUpstreamAudit.
    DeadUpstreamCleanup,
    /// TechMaster-exclusive daily 02:00 CST self-evolution & trajectory audit (isolated from Patrol and business traces).
    TechMasterRetrospective,
}

/// Typed control parameter for framework-spawned memory independent review dispatches.
/// Replaces the legacy `<memory_id>:auto|manual` encoding inside `DispatchPurpose::target_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryReviewTrigger {
    Auto,
    Manual,
}

/// Typed scope for framework-spawned memory reconcile dispatches.
/// Replaces the legacy `<run_id>:global|<project_id>` encoding inside `DispatchPurpose::target_id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileScope {
    Global,
    Project(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchPurpose {
    pub kind: DispatchPurposeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_ids: Vec<String>,
    /// Typed memory-review trigger; absent only on legacy journal entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_review_trigger: Option<MemoryReviewTrigger>,
    /// Typed memory-reconcile scope; absent only on legacy journal entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconcile_scope: Option<ReconcileScope>,
}

#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRole {
    Reviewer,
    #[serde(alias = "planner")]
    Worker,
    Auditor,
    TechMaster,
}

// @table:protocols id=ha_types.subagent_role_wire object=SubagentRole direction=inbound protocol=subagent-role-wire
const SUBAGENT_ROLE_WIRE_TABLE: &[(&str, SubagentRole)] = &[
    ("worker", SubagentRole::Worker),
    ("planner", SubagentRole::Worker),
    ("reviewer", SubagentRole::Reviewer),
    ("auditor", SubagentRole::Auditor),
    ("tech_master", SubagentRole::TechMaster),
    ("techmaster", SubagentRole::TechMaster),
];

impl SubagentRole {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            SUBAGENT_ROLE_WIRE_TABLE,
            raw,
            "SUBAGENT_ROLE_WIRE_TABLE must have unique aliases",
        )
    }
}

/// Interactive-agent mode selected by the user on the composer (e.g. TechMaster mode).
/// This is a task-level policy switch on an existing interactive agent (`explicit`/`ceo`)
/// and never changes the agent identity or turns the root task into a leaf subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractiveMode {
    TechMaster,
}

// @table:protocols id=ha_types.interactive_mode_wire object=InteractiveMode direction=inbound protocol=interactive-mode-wire
const INTERACTIVE_MODE_WIRE_TABLE: &[(&str, InteractiveMode)] = &[
    ("tech_master", InteractiveMode::TechMaster),
];

impl InteractiveMode {
    /// Whether this interactive mode is valid for the given agent role.
    /// TechMaster mode is exclusive to interactive console agents (Ceo / Explicit).
    pub fn supports_agent_role(self, role: crate::ConsoleAgentRole) -> bool {
        match self {
            Self::TechMaster => matches!(role, crate::ConsoleAgentRole::Ceo | crate::ConsoleAgentRole::Explicit),
        }
    }

    /// Strict wire parser used by HTTP/queue boundaries. Empty input means "normal mode".
    pub fn parse_wire(raw: Option<&str>) -> Result<Option<Self>, String> {
        let Some(clean) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        Self::parse_loose(clean)
            .map(Some)
            .ok_or_else(|| format!("invalid interactiveMode: {}", clean.to_ascii_lowercase()))
    }

    /// Loose parser used by journal snapshot replay; unknown legacy values restore as normal.
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            INTERACTIVE_MODE_WIRE_TABLE,
            raw,
            "INTERACTIVE_MODE_WIRE_TABLE must have unique aliases",
        )
    }
}

/// Resolves the policy subagent-role lens for a task without changing leaf-subagent semantics.
/// An interactive TechMaster-mode task is still a root interactive task (`subagent_role == None`),
/// but its prompt/tool surface/role policy/model routing use the TechMaster profile.
pub fn policy_subagent_role_for(
    interactive_mode: Option<InteractiveMode>,
    subagent_role: Option<SubagentRole>,
) -> Option<SubagentRole> {
    match interactive_mode {
        Some(InteractiveMode::TechMaster) => Some(SubagentRole::TechMaster),
        None => subagent_role,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Created,
    Queued,
    Running,
    Waiting,
    Blocked,
    ReadyForReview,
    Succeeded,
    Stopped,
    Failed,
}

// @table:protocols id=ha_types.task_status_wire object=TaskStatus direction=inbound protocol=task-status-wire
const TASK_STATUS_WIRE_TABLE: &[(&str, TaskStatus)] = &[
    ("created", TaskStatus::Created),
    ("queued", TaskStatus::Queued),
    ("running", TaskStatus::Running),
    ("waiting", TaskStatus::Waiting),
    ("ready_for_review", TaskStatus::ReadyForReview),
    ("readyforreview", TaskStatus::ReadyForReview),
    ("blocked", TaskStatus::Blocked),
    ("succeeded", TaskStatus::Succeeded),
    ("failed", TaskStatus::Failed),
    ("stopped", TaskStatus::Stopped),
];

impl TaskStatus {
    /// Strict wire/loose parser; unknown labels return `None` instead of downgrading state.
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            TASK_STATUS_WIRE_TABLE,
            raw,
            "TASK_STATUS_WIRE_TABLE must have unique aliases",
        )
    }

    pub fn is_terminal(self) -> bool {
        crate::lookup_task_lifecycle_flags(self).is_terminal
    }

    pub fn is_live(self) -> bool {
        crate::lookup_task_lifecycle_flags(self).is_live
    }

    pub fn is_in_flight(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Running | Self::Waiting | Self::Blocked | Self::ReadyForReview
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStage {
    Dispatching,
    Executing,
    WaitingUser,
    BlockedEscalated,
    ReadyForReview,
    Closed,
}

// @table:protocols id=ha_types.task_stage_wire object=TaskStage direction=inbound protocol=task-stage-wire
const TASK_STAGE_WIRE_TABLE: &[(&str, TaskStage)] = &[
    ("dispatching", TaskStage::Dispatching),
    ("executing", TaskStage::Executing),
    ("in_progress", TaskStage::Executing),
    ("waiting_user", TaskStage::WaitingUser),
    ("waitinguser", TaskStage::WaitingUser),
    ("blocked_escalated", TaskStage::BlockedEscalated),
    ("blockedescalated", TaskStage::BlockedEscalated),
    ("ready_for_review", TaskStage::ReadyForReview),
    ("readyforreview", TaskStage::ReadyForReview),
    ("closed", TaskStage::Closed),
];

impl TaskStage {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            TASK_STAGE_WIRE_TABLE,
            raw,
            "TASK_STAGE_WIRE_TABLE must have unique aliases",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskAuthorityRole {
    Creator,
    ProjectCreator,
    Manager,
    Executor,
    Reviewer,
    Admin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskParticipant {
    pub actor_id: String,
    pub role: TaskAuthorityRole,
    pub joined_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressedCheckpoint {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default)]
    pub key_facts: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<FileChangeRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    #[default]
    TurnTerminal,
    AutoRotation,
    AgentSave,
}

impl CheckpointKind {
    pub fn is_turn_terminal(&self) -> bool {
        matches!(self, Self::TurnTerminal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointCompactionStatus {
    Compacted,
    Pending,
    #[default]
    MechanicalOnly,
}

impl CheckpointCompactionStatus {
    pub fn is_mechanical_only(&self) -> bool {
        matches!(self, Self::MechanicalOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointBranchStatus {
    #[default]
    Active,
    Abandoned,
}

impl CheckpointBranchStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileFingerprint {
    pub status: String,
    #[serde(default, alias = "contentHash")]
    pub mtime_ns: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFingerprint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_head: Option<String>,
    #[serde(default)]
    pub is_git_repo: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dirty_files: BTreeMap<String, WorkspaceFileFingerprint>,
}

/// Authoritative runtime policy version stamped onto every newly committed checkpoint.
/// Bump when routing, governance, lifecycle, or review policy rules change across OTA.
pub const CURRENT_POLICY_VERSION: &str = "policy-v2";

/// Authoritative runtime tool-schema version stamped onto every newly committed checkpoint.
/// Bump when model-exposed tool names or parameter schemas change across OTA (e.g. Q3 convergence).
pub const CURRENT_TOOL_SCHEMA_VERSION: &str = "tool-schema-v2";

/// Deterministic compatibility classification comparing a persisted checkpoint's pinned
/// versions against the active runtime's authoritative versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointVersionCompat {
    /// Both `policy_version` and `tool_schema_version` match the active runtime.
    ExactMatch,
    /// At least one version field is missing (pre-versioned legacy checkpoint) or differs.
    Mismatch {
        checkpoint_policy: Option<String>,
        current_policy: &'static str,
        checkpoint_tool_schema: Option<String>,
        current_tool_schema: &'static str,
        policy_mismatch: bool,
        tool_schema_mismatch: bool,
        is_legacy_unversioned: bool,
    },
}

impl CheckpointVersionCompat {
    pub fn evaluate(checkpoint: &CheckpointData) -> Self {
        Self::evaluate_against(
            checkpoint,
            CURRENT_POLICY_VERSION,
            CURRENT_TOOL_SCHEMA_VERSION,
        )
    }

    pub fn evaluate_against(
        checkpoint: &CheckpointData,
        current_policy: &'static str,
        current_tool_schema: &'static str,
    ) -> Self {
        let cp_policy = checkpoint
            .policy_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cp_schema = checkpoint
            .tool_schema_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let policy_mismatch = cp_policy != Some(current_policy);
        let tool_schema_mismatch = cp_schema != Some(current_tool_schema);
        let is_legacy_unversioned = cp_policy.is_none() && cp_schema.is_none();
        if !policy_mismatch && !tool_schema_mismatch {
            Self::ExactMatch
        } else {
            Self::Mismatch {
                checkpoint_policy: cp_policy.map(ToString::to_string),
                current_policy,
                checkpoint_tool_schema: cp_schema.map(ToString::to_string),
                current_tool_schema,
                policy_mismatch,
                tool_schema_mismatch,
                is_legacy_unversioned,
            }
        }
    }

    pub fn requires_tool_schema_reset(&self) -> bool {
        matches!(
            self,
            Self::Mismatch {
                tool_schema_mismatch: true,
                ..
            }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseoutChecklist {
    pub goals_done: bool,
    pub verified: bool,
    pub resources_cleaned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseoutMetadata {
    pub learned: Option<String>,
    pub note: Option<String>,
    pub closeout_checklist: Option<CloseoutChecklist>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointData {
    pub checkpoint_id: String,
    pub outcome: String,
    /// Concise <= 50-char semantic title summarizing the goal and what was done.
    #[serde(default)]
    pub title: String,
    /// Condensed summary (goal / process / result).
    pub summary: String,
    /// Full expandable detail (evidence, full output, diff context).
    #[serde(default)]
    pub detail: String,
    /// ISO-8601 timestamp for timeline sorting and date-based pruning.
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub turn_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "CheckpointKind::is_turn_terminal")]
    pub kind: CheckpointKind,
    #[serde(default)]
    pub compaction_status: CheckpointCompactionStatus,
    #[serde(default, skip_serializing_if = "CheckpointBranchStatus::is_active")]
    pub branch_status: CheckpointBranchStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abandoned_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abandoned_lesson: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_from_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_to_seq: Option<u64>,
    /// Task-linked & semantic tags (e.g. `goal:A`, `goal:B`, `proj:...`, `ticket:...`, `task:...`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_fingerprint: Option<WorkspaceFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed: Option<CompressedCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_state: Option<Value>,
    /// Runtime policy version that produced this checkpoint (`None` for pre-versioned legacy checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<String>,
    /// Runtime tool schema version that produced this checkpoint (`None` for pre-versioned legacy checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_schema_version: Option<String>,
    /// Optional reusable lesson, pitfall, or finding captured on closeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned: Option<String>,
    /// Optional handoff, cleanup, or retention note captured on closeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Fault-tolerant pre-closeout boolean confirmation checklist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closeout_checklist: Option<CloseoutChecklist>,
    /// Auto-extracted file/code/command lookup history with journal `seq` pointers for handoff back-queries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lookup_history: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexCompressionTrigger {
    Checkpoint100,
    Context80pct,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    pub start: String,
    pub end: String,
}

/// Hierarchical session/task compression index layer (created every 100 checkpoints or >=80% context).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointIndexLayer {
    pub index_id: String,
    pub created_at: String,
    pub trigger: IndexCompressionTrigger,
    pub count: usize,
    pub from_checkpoint_id: String,
    pub to_checkpoint_id: String,
    pub checkpoint_ids: Vec<String>,
    pub time_range: TimeRange,
    pub summary: String,
    pub source_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub seq: u64,
    pub ts: String,
    pub kind: String,
    pub data: BTreeMap<String, Value>,
}

/// Structured classification describing how a failed task can be recovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorRecoveryClass {
    RecoverableInfra,
    RecoverableWithProviderSwitch,
    RequiresUserDecision,
    TerminalLogic,
}

impl ErrorRecoveryClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RecoverableInfra => "recoverable_infra",
            Self::RecoverableWithProviderSwitch => "recoverable_with_provider_switch",
            Self::RequiresUserDecision => "requires_user_decision",
            Self::TerminalLogic => "terminal_logic",
        }
    }
}

/// Parses an optional JSON value (from WAL/SSE payloads) into `ErrorRecoveryClass`.
/// Unknown strings or non-string values return `None` for backwards compatibility.
pub fn parse_error_recovery_class(v: &Value) -> Option<ErrorRecoveryClass> {
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    serde_json::from_value(Value::String(s.to_ascii_lowercase())).ok()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskErrorInfo {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_class: Option<ErrorRecoveryClass>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Done,
    Edited,
    Removed,
    Failed,
    Skipped,
}

// @table:protocols id=ha_types.plan_step_status_wire object=PlanStepStatus direction=bidirectional protocol=plan-step-status-wire
const PLAN_STEP_STATUS_WIRE_TABLE: &[(&str, PlanStepStatus)] = &[
    ("pending", PlanStepStatus::Pending),
    ("in_progress", PlanStepStatus::InProgress),
    ("done", PlanStepStatus::Done),
    ("edited", PlanStepStatus::Edited),
    ("removed", PlanStepStatus::Removed),
    ("failed", PlanStepStatus::Failed),
    ("skipped", PlanStepStatus::Skipped),
];

// @table:protocols id=ha_types.plan_step_status_legacy_alias object=PlanStepStatusLegacyAlias direction=inbound protocol=plan-step-status-legacy-alias
const PLAN_STEP_STATUS_LEGACY_ALIAS_TABLE: &[(&str, PlanStepStatus)] = &[
    ("inprogress", PlanStepStatus::InProgress),
    ("completed", PlanStepStatus::Done),
];

impl PlanStepStatus {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            PLAN_STEP_STATUS_WIRE_TABLE,
            raw,
            "PLAN_STEP_STATUS_WIRE_TABLE must have unique aliases",
        )
        .or_else(|| {
            crate::table_match::find_alias_ci(
                PLAN_STEP_STATUS_LEGACY_ALIAS_TABLE,
                raw,
                "PLAN_STEP_STATUS_LEGACY_ALIAS_TABLE must have unique aliases",
            )
        })
    }

    pub fn wire_label(self) -> &'static str {
        crate::table_match::find_label_by_value(
            PLAN_STEP_STATUS_WIRE_TABLE,
            self,
            "PLAN_STEP_STATUS_WIRE_TABLE",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub status: PlanStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOption {
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAsk {
    pub question: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<String>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    Permission,
    Feedback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    pub approval_id: String,
    pub kind: ApprovalKind,
    pub reason: String,
    pub requested_by: String,
    pub origin_initiator: String,
    pub current_approver: String,
    #[serde(default)]
    pub escalation_chain: Vec<String>,
    #[serde(default)]
    pub requires_human: bool,
    /// Set when the sandbox guard refused a *capability* (not a path). No agent-layer
    /// `approval.approve` can grant it; the request belongs to the human layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_capability: Option<crate::BlockedCapability>,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    Approved,
    ApproveRefusedCapability(BlockedCapability),
    Rejected,
    Escalated,
}

impl ApprovalOutcome {
    pub fn decision_label(&self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ApproveRefusedCapability(_) => "approve_refused_capability",
            Self::Rejected => "rejected",
            Self::Escalated => "escalated",
        }
    }

    pub fn refused_capability(&self) -> Option<BlockedCapability> {
        match self {
            Self::ApproveRefusedCapability(cap) => Some(*cap),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalChannel {
    Human,
    Agent,
    External,
}

impl ApprovalChannel {
    pub fn is_human_authority(&self) -> bool {
        matches!(self, Self::Human)
    }
}

pub const MAX_REVIEW_REJECT_ROUNDS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    #[serde(alias = "simple_task")]
    Simple,
    #[serde(alias = "small", alias = "minor", alias = "quick")]
    Fast,
    #[serde(alias = "research", alias = "readonly", alias = "audit")]
    Search,
    #[serde(alias = "dev", alias = "code", alias = "feature")]
    Coding,
    #[serde(alias = "fix", alias = "bugfix")]
    Debug,
    Work,
}

// @table:protocols id=ha_types.task_kind_alias object=TaskKind direction=inbound
const TASK_KIND_ALIAS_TABLE: &[(&str, TaskKind)] = &[
    ("simple", TaskKind::Simple),
    ("simple_task", TaskKind::Simple),
    ("simple-task", TaskKind::Simple),
    ("discussion", TaskKind::Simple),
    ("fast", TaskKind::Fast),
    ("small", TaskKind::Fast),
    ("minor", TaskKind::Fast),
    ("quick", TaskKind::Fast),
    ("search", TaskKind::Search),
    ("research", TaskKind::Search),
    ("readonly", TaskKind::Search),
    ("audit", TaskKind::Search),
    ("coding", TaskKind::Coding),
    ("dev", TaskKind::Coding),
    ("code", TaskKind::Coding),
    ("implement", TaskKind::Coding),
    ("refactor", TaskKind::Coding),
    ("feature", TaskKind::Coding),
    ("debug", TaskKind::Debug),
    ("fix", TaskKind::Debug),
    ("bugfix", TaskKind::Debug),
    ("bug", TaskKind::Debug),
    ("work", TaskKind::Work),
];

impl TaskKind {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            TASK_KIND_ALIAS_TABLE,
            raw,
            "TASK_KIND_ALIAS_TABLE must have unique aliases",
        )
    }

    pub fn requires_plan_and_review(self) -> bool {
        matches!(self, Self::Coding | Self::Debug | Self::Work)
    }

    pub fn skips_plan_and_review_gate(self) -> bool {
        matches!(self, Self::Simple | Self::Fast | Self::Search)
    }
}

/// Six structured engineering/task delivery outcomes (Contract 3):
/// Replaces Chinese-keyword sniffing (`"仅规划"`, `"未修复"`, etc.) with a typed enum
/// consumed uniformly by `task.close`, `ticket.resolve`, `bug.update`, `turn.end`,
/// `system:reconcile`, and `availableOperations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryOutcome {
    /// Read-only investigation / root-cause analysis completed; zero code fix claimed.
    InvestigatedOnly,
    /// Design or implementation plan proposed; execution not yet completed.
    PlanProposed,
    /// Code/config changes executed, awaiting independent Reviewer verification.
    ExecutedPendingReview,
    /// Verified engineering deliverable (or completed non-engineering task) ready for formal closure.
    VerifiedDelivered,
    /// Deliverable or collaboration rejected / aborted / obsolete.
    Rejected,
    /// Execution responsibility handed off to downstream or returned to upstream owner.
    HandedOff,
}

// @table:protocols id=ha_types.delivery_outcome_alias object=DeliveryOutcome direction=inbound
const DELIVERY_OUTCOME_ALIAS_TABLE: &[(&str, DeliveryOutcome)] = &[
    ("investigated_only", DeliveryOutcome::InvestigatedOnly),
    ("investigatedonly", DeliveryOutcome::InvestigatedOnly),
    ("plan_proposed", DeliveryOutcome::PlanProposed),
    ("planproposed", DeliveryOutcome::PlanProposed),
    ("executed_pending_review", DeliveryOutcome::ExecutedPendingReview),
    ("executedpendingreview", DeliveryOutcome::ExecutedPendingReview),
    ("verified_delivered", DeliveryOutcome::VerifiedDelivered),
    ("verifieddelivered", DeliveryOutcome::VerifiedDelivered),
    ("rejected", DeliveryOutcome::Rejected),
    ("handed_off", DeliveryOutcome::HandedOff),
    ("handedoff", DeliveryOutcome::HandedOff),
];

impl DeliveryOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvestigatedOnly => "investigated_only",
            Self::PlanProposed => "plan_proposed",
            Self::ExecutedPendingReview => "executed_pending_review",
            Self::VerifiedDelivered => "verified_delivered",
            Self::Rejected => "rejected",
            Self::HandedOff => "handed_off",
        }
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_ci(
            DELIVERY_OUTCOME_ALIAS_TABLE,
            raw,
            "DELIVERY_OUTCOME_ALIAS_TABLE must have unique aliases",
        )
    }

    /// True ONLY when this delivery outcome represents an actual verified deliverable eligible
    /// to resolve an engineering `Ticket` or mark a `Bug`/`Feature` archive as `Resolved`.
    pub const fn resolves_business_archive(self) -> bool {
        matches!(self, Self::VerifiedDelivered)
    }
}

/// Three-tier risk-based review policy level decided via `REVIEW_TIER_POLICY_TABLE`:
/// - `L0MechanicalExempt`: `<= 3` files, no high-risk chip/table/store/security/protocol surfaces,
///   and either docs/minor config only or mechanically verified via compile + test pass receipt.
/// - `L1ConsolidatedRoot`: routine multi-file feature/fix -> single consolidated Reviewer at root closeout.
/// - `L2MandatoryFull`: high-risk surfaces -> mandatory full standalone Reviewer + `ReviewReceipt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewTier {
    L0MechanicalExempt,
    #[default]
    L1ConsolidatedRoot,
    L2MandatoryFull,
}

impl ReviewTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L0MechanicalExempt => "l0_mechanical_exempt",
            Self::L1ConsolidatedRoot => "l1_consolidated_root",
            Self::L2MandatoryFull => "l2_mandatory_full",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::L0MechanicalExempt => "L0 机械可证免独立审",
            Self::L1ConsolidatedRoot => "L1 根任务单次汇总审",
            Self::L2MandatoryFull => "L2 高风险强制独审",
        }
    }
}

/// Runtime-minted, unforgeable receipt issued ONLY when an independent `reviewer`
/// subagent finishes its turn with a verified standalone `.md` review report.
/// Intra-project reviews bind directly to `(reviewer_task_id, reviewed_task_id, reviewed_delivery_version)`
/// without requiring a synthetic `review_ticket_id` (`None`), while preserving historical readability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReceipt {
    pub receipt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_ticket_id: Option<String>,
    pub reviewer_task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_delivery_version: Option<u64>,
    pub reviewer_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_model: Option<String>,
    pub verdict: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    pub issued_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProseUpdate {
    pub seq: u64,
    pub ts: String,
    pub text: String,
    #[serde(default)]
    pub turn_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPatchMode {
    #[default]
    Append,
    Replace,
}

// @table:protocols id=ha_types.goal_patch_mode_alias object=GoalPatchMode direction=inbound
const GOAL_PATCH_MODE_ALIAS_TABLE: &[(&str, GoalPatchMode)] = &[
    ("replace", GoalPatchMode::Replace),
    ("reset", GoalPatchMode::Replace),
    ("rewrite", GoalPatchMode::Replace),
    ("override", GoalPatchMode::Replace),
];

impl GoalPatchMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Replace => "replace",
        }
    }

    pub fn parse_loose(raw: &str) -> Self {
        crate::table_match::find_alias_ci(
            GOAL_PATCH_MODE_ALIAS_TABLE,
            raw,
            "GOAL_PATCH_MODE_ALIAS_TABLE must have unique aliases",
        )
        .unwrap_or(Self::Append)
    }
}

/// Normalizes a task portfolio short goal identifier (e.g. `"A"`, `"任务A"`, `"goal:A"`)
/// into canonical `"goal:<id>"` form; returns empty string when blank.
pub fn normalize_goal_short_tag(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // `get(..5)` only yields a slice when byte 5 is a UTF-8 char boundary, so arbitrary
    // multi-byte goal labels (e.g. "真机四项…") can never panic on slicing.
    let body = if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("goal:"))
    {
        trimmed.get(5..).unwrap_or("").trim()
    } else if let Some(rest) = trimmed.strip_prefix("任务") {
        let r = rest.trim();
        if r.is_empty() { trimmed } else { r }
    } else {
        trimmed
    };
    if body.is_empty() {
        String::new()
    } else {
        format!("goal:{body}")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalPortfolioPatchMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_task_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalPatchEntry {
    pub patch_seq: u64,
    #[serde(default)]
    pub mode: GoalPatchMode,
    pub text: String,
    pub ts: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_event_id: Option<String>,
    /// Optional multi-task portfolio short goal tag (e.g. `goal:A`, `goal:B`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    /// Optional portfolio status (`active` | `waiting` | `blocked` | `done` | `cancelled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_status: Option<String>,
    /// Optional child tasks / cross-workspace Tickets linked to this portfolio goal item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_task_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub task_id: String,
    pub title: String,
    pub directive: String,
    /// Append-only goal supplement/amendment patches for this same task so warm KV-cache
    /// prefixes stay frozen and cold rebuilds fold patches into `Layer::Directive`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goal_patches: Vec<GoalPatchEntry>,
    #[serde(default)]
    pub active_goal_patch_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    /// Task that dispatched/spawned this task when lineage is detached from `parent_task_id`
    /// (for example delegated peers in the shared interactive session). Used for precise
    /// result/wakeup routing across parallel tagged root tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    /// Authoritative business archive associations (`BUG-...` / `FEAT-...`) persisted directly
    /// in `"task.created"` / `"task.updated"` so ticketless tasks retain rebuildable archive lineage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bug_ids: Vec<String>,
    /// Canonical dispatch wire kind (`simple`, `fast`, `search`, `discussion`, `bug`, `debug`,
    /// `feature`, `dev`, `work`) persisted at creation so `bug`/`feature` vs `debug`/`dev`
    /// review policy never drifts after daemon restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_dispatch_kind: Option<String>,
    /// Structured delivery outcome recorded on `turn.end` / `task.close`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_outcome: Option<DeliveryOutcome>,
    /// Monotonically increasing delivery version incremented whenever this task or a child
    /// Worker records newly un-accounted file modifications, invalidating stale `ReviewReceipt`s.
    #[serde(default)]
    pub delivery_version: u64,
    /// Manager-selected node acceptance gate. A successful worker turn remains submitted until
    /// the Manager closes this task successfully; the field is journal-derived and survives restart.
    #[serde(default)]
    pub requires_manager_acceptance: bool,
    /// Deduplicated modification source tokens (`self:<checkpoint_id>`, `child:<task_id>:ckpt:<checkpoint_id>`,
    /// `child:<task_id>:v:<delivery_version>`) already folded into `delivery_version`, preventing
    /// duplicate returns of the same child result from advancing `delivery_version` twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounted_delivery_sources: Vec<String>,
    /// Structural delivery event IDs already durably consumed by this task (collaboration callbacks,
    /// ticket returns, inbox/child relays, user FIFO prompts) for exact single-consumption idempotency across restarts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_delivery_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_id: Option<String>,
    /// Explicit dynamic Leader agent key for this root/goal task when held or delegated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_agent: Option<String>,
    pub owner_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<TaskStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<TaskParticipant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub requires_creator_close: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_role: Option<SubagentRole>,
    /// Interactive-agent execution mode selected by the user (e.g. TechMaster mode).
    /// Kept separate from `subagent_role` so mode tasks remain root interactive tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactive_mode: Option<InteractiveMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<TaskKind>,
    #[serde(default, skip_serializing_if = "TaskCategory::is_standard")]
    pub task_category: TaskCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_purpose: Option<DispatchPurpose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_override_pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_wake_policy: Option<ManagedExecWakePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependency_requirements: BTreeMap<String, DependencyRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_delivery_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_delivery_version: Option<u64>,
    /// Exact Manager feedback for the current rejected delivery. The rejected checkpoint remains
    /// the worker's submitted result; this field carries only the Manager's correction request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_mcp_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cwd: Option<String>,
    pub status: TaskStatus,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub turn_count: u64,
    #[serde(default)]
    pub retry_count: u64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<CheckpointData>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<CheckpointData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_checkpoint_id: Option<String>,
    #[serde(default)]
    pub branch_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_branch_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_scanned_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_audit_source_task_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<TaskErrorInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ask: Option<PendingAsk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_approval: Option<PendingApproval>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_steps: Vec<PlanStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_receipts: Vec<ReviewReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_extra_paths: Vec<String>,
    #[serde(default)]
    pub last_input_is_human_origin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_board_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_on_board: Option<String>,
    /// Deduplicated normalized paths modified across this task's tool executions and checkpoints,
    /// retained even after cold-task checkpoint slimming so `projection.rs` / `review_gate.rs`
    /// evaluate `ReviewTier` in O(1) memory with zero disk I/O.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    /// Latest mechanical verification result `(ok, summary)` executed *after* the most recent
    /// file modification in this task's journal, folded incrementally by `ha-store`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_verification: Option<(bool, String)>,
    /// Settled natural-language `model.text` process updates recorded during turns so the
    /// Session stable zone can render narrative progress without dumping raw tool calls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prose_updates: Vec<TaskProseUpdate>,
}

/// Canonical path normalizer shared by `ha-store` incremental snapshot folding and `ha-operators` review tiering.
pub fn normalize_review_path(path: &str) -> String {
    pipeline_runtime::operators::parse_gate::normalize_rel_path(path)
}

// @table:protocols id=ha_types.human_origin_input_source_wire object=HumanOriginInputSource direction=inbound protocol=human-origin-input-source-wire
pub const HUMAN_ORIGIN_INPUT_SOURCE_WIRE_TABLE: &[(&str, bool)] = &[
    ("user", true),
    ("human", true),
    ("steer", true),
    ("answer", true),
    ("chat_reuse", true),
];

/// Returns `true` when a journal `task.input` `source` wire label represents direct human origin.
pub fn is_human_origin_input_source(raw: &str) -> bool {
    crate::table_match::find_alias_exact(
        HUMAN_ORIGIN_INPUT_SOURCE_WIRE_TABLE,
        raw,
        "HUMAN_ORIGIN_INPUT_SOURCE_WIRE_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

// @table:protocols id=ha_types.shell_verification_tool_wire object=ShellVerificationToolWire direction=inbound protocol=shell-verification-tool-wire
pub const SHELL_VERIFICATION_TOOL_WIRE_TABLE: &[(&str, bool)] = &[
    ("exec_command", true),
    ("run_command", true),
    ("shell", true),
    ("remote.exec", true),
    ("bash", true),
];

/// Returns `true` when a persisted `tool.call` name corresponds to a shell command carrier
/// eligible for mechanical verification command tracking.
pub fn is_shell_verification_tool_wire(name: &str) -> bool {
    crate::table_match::find_alias_exact(
        SHELL_VERIFICATION_TOOL_WIRE_TABLE,
        name,
        "SHELL_VERIFICATION_TOOL_WIRE_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

// @table:protocols id=ha_types.file_mutation_tool_wire object=FileMutationToolWire direction=inbound protocol=file-mutation-tool-wire
pub const FILE_MUTATION_TOOL_WIRE_TABLE: &[(&str, bool)] = &[
    ("edit_file", true),
    ("write_file", true),
    ("file.write", true),
    ("file.edit", true),
    ("apply_patch", true),
];

/// Returns `true` when a persisted `tool.result` tool name mutates workspace files and must
/// invalidate stale mechanical verification markers.
pub fn is_file_mutation_tool_wire(name: &str) -> bool {
    crate::table_match::find_alias_exact(
        FILE_MUTATION_TOOL_WIRE_TABLE,
        name,
        "FILE_MUTATION_TOOL_WIRE_TABLE must have unique wire keys",
    )
    .unwrap_or(false)
}

/// Shared predicate identifying compile/test/verify commands across `ha-store` and `ha-operators`.
pub fn command_looks_like_verification(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    [
        "cargo check",
        "cargo test",
        "cargo clippy",
        "cargo build",
        "appsdk verify",
        "pytest",
        "vitest",
        "jest",
        "npm test",
        "pnpm test",
        "bun test",
        "node --test",
        "swift test",
        "go test",
        "tsc",
        "eslint",
        "ruff",
        "mypy",
        "unittest",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedExecKind {
    LocalShell,
    RemoteExec,
    BrowserTakeover,
    McpCall,
    CuaOp,
    ImageGenerate,
    NodeUpgrade,
    FileTransfer,
    BrowserOp,
    VscreenOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedExecStatus {
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    InterruptedByRestart,
}

impl ManagedExecStatus {
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedExecWakePolicy {
    #[default]
    Each,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedExecJobRecord {
    pub job_id: String,
    pub task_id: String,
    pub holder_agent: String,
    pub kind: ManagedExecKind,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    pub timeout_secs: u64,
    #[serde(default)]
    pub wake_policy: ManagedExecWakePolicy,
    pub status: ManagedExecStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub log_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub delivered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_event_id: Option<String>,
    #[serde(default)]
    pub file_changes_recorded: usize,
}

impl TaskSnapshot {
    /// Policy lens used for prompt/tool surface/role policy/model routing.
    /// Mode tasks keep `subagent_role == None` while selecting the TechMaster profile.
    pub fn policy_subagent_role(&self) -> Option<SubagentRole> {
        policy_subagent_role_for(self.interactive_mode, self.subagent_role)
    }

    pub fn is_tech_master_mode(&self) -> bool {
        self.interactive_mode == Some(InteractiveMode::TechMaster)
    }

    pub fn is_design_member(&self) -> bool {
        self.task_category == TaskCategory::DesignMember
            || self.agent_key.as_deref().is_some_and(is_design_agent_key)
            || self.manager_id.as_deref().is_some_and(is_design_agent_key)
    }

    pub fn is_deep_audit(&self) -> bool {
        self.task_category == TaskCategory::DeepAudit
            || self.subagent_role == Some(SubagentRole::Auditor)
    }

    pub fn is_system_diagnostic(&self) -> bool {
        self.task_category == TaskCategory::SystemDiagnostic
    }

    pub fn is_system_wakeup_or_diagnostic(&self) -> bool {
        if self.is_system_diagnostic() || self.task_category == TaskCategory::WakeupRelay {
            return true;
        }
        if self
            .dispatch_purpose
            .as_ref()
            .is_some_and(|dp| dp.kind == DispatchPurposeKind::WakeupRelay)
        {
            return true;
        }
        if self.creator_id.as_deref().is_some_and(|c| {
            c.eq_ignore_ascii_case("framework-monitor")
                || c.eq_ignore_ascii_case("system:boot")
                || c.eq_ignore_ascii_case("system:reconcile")
        }) {
            return true;
        }
        let title = self.title.trim();
        title.starts_with("[生命周期守护唤醒]")
            || title.starts_with("[启动自检")
            || title.starts_with("持票唤醒推进：")
            || title.starts_with("重启自检")
    }

    pub fn is_memory_background(&self) -> bool {
        self.task_category == TaskCategory::MemoryAudit
            || self.agent_key.as_deref().is_some_and(|k| {
                crate::ConsoleAgentRole::from_agent_key(k) == crate::ConsoleAgentRole::Memory
            })
            || self.dispatch_purpose.as_ref().is_some_and(|dp| {
                matches!(
                    dp.kind,
                    DispatchPurposeKind::MemoryAudit | DispatchPurposeKind::MemoryReconcile
                )
            })
    }

    pub fn is_internal_ticket_task(&self) -> bool {
        self.ticket_id.is_some()
            || self.is_memory_background()
            || self.subagent_role.is_some()
            || self.task_category != TaskCategory::Standard
    }

    pub fn skips_memory_curation(&self) -> bool {
        if self.task_category != TaskCategory::Standard {
            return true;
        }
        if self.is_design_member() || self.is_memory_background() || self.is_tech_master_mode() {
            return true;
        }
        false
    }
}

/// Consecutive crash-interrupted boot strikes before a task is quarantined as a poison pill (ADR §5.2).
pub const POISON_PILL_CRASH_THRESHOLD: usize = 3;

/// Retry count threshold before a task is quarantined as a poison pill (ADR §5.2).
pub const POISON_PILL_RETRY_THRESHOLD: u64 = 10;

/// Durable dead-letter record persisted as `"task.quarantined"` in a task's WAL (ADR §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskQuarantineRecord {
    pub task_id: String,
    pub reason: String,
    pub crash_strikes: usize,
    pub retry_count: u64,
    pub previous_status: String,
    pub evidence: String,
    pub quarantined_at: String,
}

/// Durable WAL marker proving a high-risk external side-effect tool call already completed
/// on the wire so crash-window replays deduplicate instead of re-executing (ADR §5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSideEffectCommitRecord {
    pub tool_call_id: String,
    pub idempotency_key: String,
    pub tool_name: String,
    pub side_effect_domain: String,
    pub ok: bool,
    pub output: String,
    pub committed_at: String,
}

pub type TaskSnapshotBuilder<'a> =
    Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + 'a>;

pub trait JournalSink: Send + Sync {
    fn journal_path(&self, task_id: &str) -> std::path::PathBuf;
    fn append(
        &self,
        path: &std::path::Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError>;
    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot>;
    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: TaskSnapshotBuilder<'_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>;
}

#[cfg(test)]
mod checkpoint_version_tests {
    use super::*;

    #[test]
    fn legacy_checkpoint_json_deserializes_with_none_versions_and_skips_none_on_serialize() {
        let legacy_json = r#"{
            "checkpointId": "ckpt-legacy-01",
            "outcome": "succeeded",
            "summary": "Pre-OTA summary",
            "turnCount": 3
        }"#;
        let parsed: CheckpointData =
            serde_json::from_str(legacy_json).expect("legacy checkpoint must deserialize");
        assert_eq!(parsed.checkpoint_id, "ckpt-legacy-01");
        assert_eq!(parsed.summary, "Pre-OTA summary");
        assert_eq!(parsed.policy_version, None);
        assert_eq!(parsed.tool_schema_version, None);

        let reserialized = serde_json::to_value(&parsed).expect("serialize legacy checkpoint");
        assert!(reserialized.get("policyVersion").is_none());
        assert!(reserialized.get("toolSchemaVersion").is_none());

        let compat = CheckpointVersionCompat::evaluate(&parsed);
        assert_eq!(
            compat,
            CheckpointVersionCompat::Mismatch {
                checkpoint_policy: None,
                current_policy: CURRENT_POLICY_VERSION,
                checkpoint_tool_schema: None,
                current_tool_schema: CURRENT_TOOL_SCHEMA_VERSION,
                policy_mismatch: true,
                tool_schema_mismatch: true,
                is_legacy_unversioned: true,
            }
        );
        assert!(compat.requires_tool_schema_reset());
    }

    #[test]
    fn versioned_checkpoint_roundtrips_and_detects_exact_or_mismatched_versions() {
        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-v1".into(),
            outcome: "continued".into(),
            summary: "Versioned summary".into(),
            policy_version: Some(CURRENT_POLICY_VERSION.into()),
            tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.into()),
            ..Default::default()
        };
        let json = serde_json::to_value(&ckpt).expect("serialize versioned checkpoint");
        assert_eq!(
            json.get("policyVersion").and_then(Value::as_str),
            Some(CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            json.get("toolSchemaVersion").and_then(Value::as_str),
            Some(CURRENT_TOOL_SCHEMA_VERSION)
        );
        let roundtrip: CheckpointData =
            serde_json::from_value(json).expect("deserialize versioned checkpoint");
        assert_eq!(
            CheckpointVersionCompat::evaluate(&roundtrip),
            CheckpointVersionCompat::ExactMatch
        );

        let policy_only = CheckpointData {
            policy_version: Some("policy-v0".into()),
            ..ckpt.clone()
        };
        let policy_compat = CheckpointVersionCompat::evaluate(&policy_only);
        assert!(!policy_compat.requires_tool_schema_reset());
        assert!(matches!(
            policy_compat,
            CheckpointVersionCompat::Mismatch {
                policy_mismatch: true,
                tool_schema_mismatch: false,
                is_legacy_unversioned: false,
                ..
            }
        ));

        let schema_only = CheckpointData {
            tool_schema_version: Some("tool-schema-v0".into()),
            ..ckpt
        };
        let schema_compat = CheckpointVersionCompat::evaluate(&schema_only);
        assert!(schema_compat.requires_tool_schema_reset());
        assert!(matches!(
            schema_compat,
            CheckpointVersionCompat::Mismatch {
                policy_mismatch: false,
                tool_schema_mismatch: true,
                is_legacy_unversioned: false,
                ..
            }
        ));
    }

    #[test]
    fn task_error_info_recovery_class_is_backwards_compatible() {
        let legacy: TaskErrorInfo =
            serde_json::from_str(r#"{"code":"provider.500","message":"boom","retryable":true}"#)
                .expect("legacy TaskErrorInfo without recoveryClass must deserialize");
        assert_eq!(legacy.recovery_class, None);
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("recoveryClass").is_none());

        let modern = TaskErrorInfo {
            code: "provider.network".into(),
            message: "connection refused".into(),
            retryable: false,
            recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
        };
        let modern_json = serde_json::to_value(&modern).unwrap();
        assert_eq!(
            modern_json.get("recoveryClass").and_then(Value::as_str),
            Some("recoverable_infra")
        );
        let roundtrip: TaskErrorInfo = serde_json::from_value(modern_json).unwrap();
        assert_eq!(
            roundtrip.recovery_class,
            Some(ErrorRecoveryClass::RecoverableInfra)
        );

        assert_eq!(
            parse_error_recovery_class(&Value::String("recoverable_with_provider_switch".into())),
            Some(ErrorRecoveryClass::RecoverableWithProviderSwitch)
        );
        assert_eq!(
            parse_error_recovery_class(&Value::String("REQUIRES_USER_DECISION".into())),
            Some(ErrorRecoveryClass::RequiresUserDecision)
        );
        assert_eq!(
            parse_error_recovery_class(&Value::String("terminal_logic".into())),
            Some(ErrorRecoveryClass::TerminalLogic)
        );
        assert_eq!(
            parse_error_recovery_class(&Value::String("unknown".into())),
            None
        );
        assert_eq!(parse_error_recovery_class(&Value::Null), None);
    }
}

#[cfg(test)]
mod goal_short_tag_tests {
    use super::normalize_goal_short_tag;

    #[test]
    fn non_ascii_goal_labels_never_panic_on_slice_boundaries() {
        assert_eq!(
            normalize_goal_short_tag("真机四项基本功能修复与全界面设计验收"),
            "goal:真机四项基本功能修复与全界面设计验收"
        );
        assert_eq!(normalize_goal_short_tag("前"), "goal:前");
        assert_eq!(normalize_goal_short_tag("任务A"), "goal:A");
        assert_eq!(normalize_goal_short_tag("任务真机"), "goal:真机");
        assert_eq!(normalize_goal_short_tag(" GOAL:abc "), "goal:abc");
        assert_eq!(normalize_goal_short_tag("#goal:A"), "goal:A");
        assert_eq!(normalize_goal_short_tag("goal:"), "");
        assert_eq!(normalize_goal_short_tag("   "), "");
    }

    #[test]
    fn every_char_boundary_prefix_is_safe() {
        for sample in [
            "真机四项基本功能修复与全界面设计验收",
            "本机可用性路由续办",
            "沿原树完成收口",
            "goal:目标🎯",
            "任务🚀目标",
            "汉字",
            "ASCII",
        ] {
            let _ = normalize_goal_short_tag(sample);
        }
    }
}

#[cfg(test)]
mod task_wire_alias_tests {
    use super::*;

    #[test]
    fn task_status_stage_and_role_tables_roundtrip_all_enum_variants() {
        for status in [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ] {
            let wire = serde_json::to_value(status).expect("serialize status");
            let raw = wire.as_str().expect("status wire string");
            assert_eq!(TaskStatus::parse_loose(raw), Some(status));
        }
        for stage in [
            TaskStage::Dispatching,
            TaskStage::Executing,
            TaskStage::WaitingUser,
            TaskStage::BlockedEscalated,
            TaskStage::ReadyForReview,
            TaskStage::Closed,
        ] {
            let wire = serde_json::to_value(stage).expect("serialize stage");
            let raw = wire.as_str().expect("stage wire string");
            assert_eq!(TaskStage::parse_loose(raw), Some(stage));
        }
        for role in [
            SubagentRole::Worker,
            SubagentRole::Reviewer,
            SubagentRole::Auditor,
            SubagentRole::TechMaster,
        ] {
            let wire = serde_json::to_value(role).expect("serialize role");
            let raw = wire.as_str().expect("role wire string");
            assert_eq!(SubagentRole::parse_loose(raw), Some(role));
        }
    }

    #[test]
    fn task_wire_aliases_are_trimmed_case_insensitive_and_reject_unknown() {
        assert_eq!(TaskStatus::parse_loose(" ReadyForReview "), Some(TaskStatus::ReadyForReview));
        assert_eq!(TaskStatus::parse_loose("ready_for_review"), Some(TaskStatus::ReadyForReview));
        assert_eq!(TaskStatus::parse_loose("teleporting"), None);
        assert_eq!(TaskStage::parse_loose("in_progress"), Some(TaskStage::Executing));
        assert_eq!(TaskStage::parse_loose("waitinguser"), Some(TaskStage::WaitingUser));
        assert_eq!(TaskStage::parse_loose("unknown_stage"), None);
        assert_eq!(SubagentRole::parse_loose("planner"), Some(SubagentRole::Worker));
        assert_eq!(SubagentRole::parse_loose("techmaster"), Some(SubagentRole::TechMaster));
        assert_eq!(SubagentRole::parse_loose("ghost"), None);
    }

    #[test]
    fn plan_step_status_wire_table_roundtrips_and_rejects_unknown() {
        for status in [
            PlanStepStatus::Pending,
            PlanStepStatus::InProgress,
            PlanStepStatus::Done,
            PlanStepStatus::Edited,
            PlanStepStatus::Removed,
            PlanStepStatus::Failed,
            PlanStepStatus::Skipped,
        ] {
            let wire = serde_json::to_value(status).expect("serialize plan step status");
            let raw = wire.as_str().expect("plan step wire string");
            assert_eq!(PlanStepStatus::parse_loose(raw), Some(status));
            assert_eq!(PlanStepStatus::parse_loose(status.wire_label()), Some(status));
        }
        assert_eq!(PlanStepStatus::parse_loose("inprogress"), Some(PlanStepStatus::InProgress));
        assert_eq!(PlanStepStatus::parse_loose("completed"), Some(PlanStepStatus::Done));
        assert_eq!(PlanStepStatus::parse_loose("teleporting"), None);
        assert_eq!(PlanStepStatus::InProgress.wire_label(), "in_progress");
        assert_eq!(PlanStepStatus::Done.wire_label(), "done");
    }
}
