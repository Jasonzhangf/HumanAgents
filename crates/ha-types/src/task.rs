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

impl TaskCategory {
    pub fn is_standard(&self) -> bool {
        matches!(self, Self::Standard)
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "design_member" | "designmember" | "design" => Some(Self::DesignMember),
            "deep_audit" | "deepaudit" => Some(Self::DeepAudit),
            "memory_audit" | "memoryaudit" => Some(Self::MemoryAudit),
            "system_diagnostic" | "systemdiagnostic" => Some(Self::SystemDiagnostic),
            "system_notice" | "systemnotice" => Some(Self::SystemNotice),
            "wakeup_relay" | "wakeuprelay" => Some(Self::WakeupRelay),
            _ => None,
        }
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchPurpose {
    pub kind: DispatchPurposeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRole {
    Planner,
    Reviewer,
    Worker,
    Auditor,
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

impl TaskStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Stopped | Self::Failed)
    }

    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Created
                | Self::Queued
                | Self::Running
                | Self::Waiting
                | Self::Blocked
                | Self::ReadyForReview
        )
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLease {
    pub run_id: String,
    pub holder: String,
    pub pid: u32,
    pub acquired_at: String,
    pub turn_count_at_start: u64,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub compressed: Option<CompressedCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_state: Option<Value>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskErrorInfo {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// Authoritative outcome of resolving a pending approval.
///
/// This is the single source of truth for what a decision actually did. Callers derive the
/// `decision` they report (tool receipts, HTTP, UI) from it instead of re-reading the task
/// snapshot, so a receipt can never claim a grant that never happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    /// Permission/feedback granted; the task resumes (or completes) on the same taskId.
    Approved,
    /// A human-only capability was requested and an agent layer tried to approve it: nothing was
    /// granted, execution is not resumed, and the request now waits on the human layer.
    ApproveRefusedCapability(BlockedCapability),
    Rejected,
    Escalated,
}

impl ApprovalOutcome {
    /// Stable decision label reported to callers.
    pub fn decision_label(&self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ApproveRefusedCapability(_) => "approve_refused_capability",
            Self::Rejected => "rejected",
            Self::Escalated => "escalated",
        }
    }

    /// The capability that was refused, when this outcome is a refusal.
    pub fn refused_capability(&self) -> Option<BlockedCapability> {
        match self {
            Self::ApproveRefusedCapability(cap) => Some(*cap),
            _ => None,
        }
    }
}

/// Which ingress an approval decision arrived on. This — not an `actor` string supplied in the
/// payload — is what may confer human authority for human-only capabilities.
///
/// `Human`   : the authenticated local Owner surface (HTTP UI / local console). An `actor` value
///             there cannot weaken it: the channel itself is already the human.
/// `Agent`   : in-process agent-layer resolution (Implicit / Explicit / CEO, dispatch receipts).
/// `External`: any external protocol channel (ACP / peers) whose `actor` field is caller-supplied
///             text, so it never confers human capability authority on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalChannel {
    Human,
    Agent,
    External,
}

impl ApprovalChannel {
    /// True only for an ingress that *is* the human layer by construction.
    pub fn is_human_authority(&self) -> bool {
        matches!(self, Self::Human)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailedAttempt {
    #[serde(rename = "checkpointId")]
    pub checkpoint_id: String,
    #[serde(default, rename = "parentCheckpointId", skip_serializing_if = "Option::is_none")]
    pub parent_checkpoint_id: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
}

pub const MAX_SUBTASK_DEPTH: usize = 2;
pub const MAX_REVIEW_REJECT_ROUNDS: usize = 2;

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

impl TaskKind {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "simple" | "simple_task" | "simple-task" | "discussion" => Some(Self::Simple),
            "fast" | "small" | "minor" | "quick" => Some(Self::Fast),
            "search" | "research" | "readonly" | "audit" => Some(Self::Search),
            "coding" | "dev" | "code" | "implement" | "refactor" | "feature" => Some(Self::Coding),
            "debug" | "fix" | "bugfix" | "bug" => Some(Self::Debug),
            "work" => Some(Self::Work),
            _ => None,
        }
    }

    pub fn requires_plan_and_review(self) -> bool {
        matches!(self, Self::Coding | Self::Debug | Self::Work)
    }

    pub fn skips_plan_and_review_gate(self) -> bool {
        matches!(self, Self::Simple | Self::Fast | Self::Search)
    }
}

/// Runtime-minted, unforgeable receipt issued ONLY when an independent `reviewer`
/// subagent finishes its turn with a verified standalone `.md` review report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReceipt {
    pub receipt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_ticket_id: Option<String>,
    pub reviewer_task_id: String,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub task_id: String,
    pub title: String,
    pub directive: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_agent: Option<String>,
    pub owner_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<TaskStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_lease: Option<TaskLease>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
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
    #[serde(default, rename = "failedAttempts", skip_serializing_if = "Vec::is_empty")]
    pub failed_attempts: Vec<FailedAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<TaskErrorInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_question: Option<String>,
    /// BUG-0033: notice handed to the EXECUTOR when an approver cannot grant the capability the
    /// guard refused. Projected from the `task.blocked` event and cleared by `task.input` /
    /// `task.approval_resolved`, so it is authoritative snapshot state rather than a journal
    /// window a later `seen_journal_len` write can silently skip. Never the task's `directive`.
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
    /// Authoritative business archive associations (`Bug` / `Feature` IDs) folded directly from
    /// `task.created` / `task.updated` so ticketless execution preserves lineage across arbitrary
    /// journal lengths and daemon restarts without bounded tail scans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bug_ids: Vec<String>,
    /// Authoritative wire dispatch classification (`bug` / `debug` / `feature` / `dev` / `work` /
    /// `simple` / `fast` / `search` / `discussion`) persisted atomically in `task.created`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_dispatch_kind: Option<String>,
    /// Consumed asynchronous collaboration delivery event identities folded atomically from
    /// `task.created` / `task.input` (`deliveryEventId`) for window-independent idempotency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_delivery_ids: Vec<String>,
    /// True iff the latest inbound turn trigger (`task.created` or `task.input`) originated
    /// directly from a human user (`user` / `human` / `steer` / `answer` / `chat_reuse`),
    /// rather than an internal background callback (`ticket_wakeup` / `framework_watchdog` / `comm_send` / `timer`).
    #[serde(default)]
    pub last_input_is_human_origin: bool,
}

impl TaskSnapshot {
    /// True when this task is a Design Mode panelist turn (`design:<session_id>:<member_id>`).
    pub fn is_design_member(&self) -> bool {
        self.task_category == TaskCategory::DesignMember
            || self.agent_key.as_deref().is_some_and(is_design_agent_key)
            || self.manager_id.as_deref().is_some_and(is_design_agent_key)
    }

    /// True when this task is an independent deep audit task.
    pub fn is_deep_audit(&self) -> bool {
        self.task_category == TaskCategory::DeepAudit
            || self.subagent_role == Some(SubagentRole::Auditor)
    }

    /// True when this task is a framework startup diagnostic or lifecycle guard task.
    pub fn is_system_diagnostic(&self) -> bool {
        self.task_category == TaskCategory::SystemDiagnostic
    }

    /// True when post-task memory curation must skip this task (non-standard internal tasks
    /// or tasks owned by the Memory Agent itself).
    pub fn skips_memory_curation(&self) -> bool {
        if self.task_category != TaskCategory::Standard {
            return true;
        }
        if self.is_design_member() {
            return true;
        }
        if self
            .agent_key
            .as_deref()
            .is_some_and(|k| crate::ConsoleAgentRole::from_agent_key(k) == crate::ConsoleAgentRole::Memory)
        {
            return true;
        }
        false
    }
}


/// Abstract journal sink so `ha-operators` remains decoupled from `ha-store`'s concrete implementation.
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
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>;
}
