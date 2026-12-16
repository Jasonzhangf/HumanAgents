//! Strongly-typed L3 Peripheral read-model domain ports for Subject `S11_PROJECTION`
//! (`s11_board_projection` and `s11_bug_view_projection`).
//!
//! Zero filesystem or network IO; zero Envelope/Observation wrapper types.

use super::{non_empty, ProjectScopeId};
use crate::{
    AgentRuntimeStatus, BugKind, BugRecord, ConsoleAgentRole, JournalEntry, SubagentRole,
    TaskSnapshot, TaskStatus, TicketRecord,
};
use serde_json::Value;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::{Deref, DerefMut};

/// Global summary slice inside `AuthoritativeStatusProjection`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub active_project_count: usize,
}

/// Navigation for an active inference, independent of the bounded task list.
/// An intake runs in the agent session before it has a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningTarget {
    pub agent_key: String,
    pub task_id: Option<String>,
    pub title: Option<String>,
    pub subagent_role: Option<SubagentRole>,
}

/// Per-project status slice inside `AuthoritativeStatusProjection`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub is_busy: bool,
    pub reasoning_tasks: Vec<ReasoningTarget>,
}

/// Per-agent status slice inside `AuthoritativeStatusProjection`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusProjection {
    pub live_count: usize,
    pub reasoning_count: usize,
    pub waiting_count: usize,
    pub runtime_status: String,
    pub active_task_ids: Vec<String>,
}

/// Single-exit authoritative status projection emitted by `S11_BOARD_PROJECTION`
/// (`GET /api/state/snapshot` and embedded in `GET /api/liveness`). Sidebar, Header,
/// Board, and Global Dashboard all consume this exact projection without client-side
/// re-aggregation or secondary overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeStatusProjection {
    pub tasks_version: u64,
    pub global: GlobalStatusProjection,
    pub projects: BTreeMap<String, ProjectStatusProjection>,
    pub agents: BTreeMap<String, AgentStatusProjection>,
}

/// Active intake session fact passed into `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveIntakeProjectionInput {
    pub project_id: String,
    pub agent_key: String,
}

/// Read-model target mode entering `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardProjectionMode {
    /// Non-UI unified snapshot (`unified_state_snapshot_opts` / `board.read`).
    UnifiedStateSnapshot,
    /// Scoped DAG & slot summary (`scope_status`).
    ScopeStatus,
    /// Authoritative Project Center projection (`project_center_data`).
    ProjectCenter,
    /// Global/project/agent sidebar & header status snapshot (`authoritative_status_projection`).
    AuthoritativeStatus,
}

/// Requested Project Center section slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BoardSectionFilter {
    #[default]
    All,
    Overview,
    Board,
    Members,
    Graph,
}

impl BoardSectionFilter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Overview => "overview",
            Self::Board => "board",
            Self::Members => "members",
            Self::Graph => "graph",
        }
    }
}

/// Read-model board lane classification mirrored from `BoardLane`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectedBoardLaneKind {
    Running,
    Waiting,
    ReadyForReview,
    Completed,
    Archived,
}

impl ProjectedBoardLaneKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::ReadyForReview => "ready_for_review",
            Self::Completed => "completed",
            Self::Archived => "archived",
        }
    }
}

/// Read-model Project Center column classification mirrored from `ProjectCenterBoardColumn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectedCenterColumnKind {
    Pending,
    InProgress,
    PendingReview,
    Done,
}

impl ProjectedCenterColumnKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::PendingReview => "pending_review",
            Self::Done => "done",
        }
    }
}

/// Strongly-typed scope identity entering `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardScopeRef {
    caller_agent_key: String,
    caller_role: ConsoleAgentRole,
    requested_project: Option<ProjectScopeId>,
}

impl BoardScopeRef {
    pub fn new(
        caller_agent_key: &str,
        requested_project: Option<ProjectScopeId>,
    ) -> Result<Self, String> {
        let clean_caller = non_empty(caller_agent_key, "callerAgentKey")?;
        let caller_role = ConsoleAgentRole::from_agent_key(&clean_caller);
        Ok(Self {
            caller_agent_key: clean_caller,
            caller_role,
            requested_project,
        })
    }

    pub fn caller_agent_key(&self) -> &str {
        &self.caller_agent_key
    }

    pub fn caller_role(&self) -> ConsoleAgentRole {
        self.caller_role
    }

    pub fn requested_project(&self) -> Option<&ProjectScopeId> {
        self.requested_project.as_ref()
    }
}

/// Cold read-only runtime state snapshot injected via `&BoardProjectionContext` into `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardProjectionContext {
    pub tasks_version: u64,
    pub known_project_ids: Vec<String>,
    pub known_agent_keys: Vec<String>,
    pub active_task_ids: Vec<String>,
    pub queued_task_ids: Vec<String>,
    pub pending_timer_task_ids: Vec<String>,
    pub active_intakes: Vec<ActiveIntakeProjectionInput>,
    pub tasks: Vec<TaskSnapshot>,
    pub tickets: Vec<TicketRecord>,
    pub design_paused_count: usize,
}

/// Raw read-model request entering `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardProjectionRequest {
    pub mode: BoardProjectionMode,
    pub caller_agent_key: String,
    pub project_id: Option<String>,
    pub root_task_id: Option<String>,
    pub viewer_agent_key: Option<String>,
    pub section: Option<String>,
    pub boot_check: bool,
    pub include_tickets: bool,
    pub history_limit: Option<usize>,
    pub history_offset: usize,
    pub done_limit: Option<usize>,
    pub done_offset: usize,
    pub deliverables_limit: Option<usize>,
}

/// Port emitted by `ValidateBoardProjectionScope` after validating caller scope,
/// visibility boundaries, section routing, and pagination bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBoardProjectionScope {
    pub mode: BoardProjectionMode,
    pub scope: BoardScopeRef,
    pub scoped_project: Option<ProjectScopeId>,
    pub can_query_foreign_project_scope: bool,
    pub can_see_foreign_projects: bool,
    pub section: BoardSectionFilter,
    pub need_overview: bool,
    pub need_board: bool,
    pub need_members: bool,
    pub need_graph: bool,
    pub root_task_id: Option<String>,
    pub viewer_agent_key: String,
    pub boot_check: bool,
    pub include_tickets: bool,
    pub history_limit: usize,
    pub history_offset: usize,
    pub done_limit: usize,
    pub done_offset: usize,
    pub deliverables_limit: usize,
}

/// Purely derived per-task board projection metadata emitted inside `AdmittedBoardProjection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTaskBoardFacts {
    pub task_id: String,
    pub effective_status: TaskStatus,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
    pub waiting_on_timer: bool,
    pub board_lane: ProjectedBoardLaneKind,
    pub center_column: ProjectedCenterColumnKind,
    pub awaits_review: bool,
    pub has_ever_run: bool,
    pub is_live: bool,
    pub is_in_flight: bool,
    pub is_attention: bool,
}

/// Aggregated task counts across the 5 board lanes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBoardLaneCounts {
    pub running: usize,
    pub waiting: usize,
    pub ready_for_review: usize,
    pub completed: usize,
    pub archived: usize,
}

/// Aggregated task counts across Project Center board columns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedCenterBoardCounts {
    pub pending: usize,
    pub in_progress: usize,
    pub pending_review: usize,
    pub done: usize,
}

/// Admitted read-model board projection plan emitted by `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedBoardProjection {
    pub mode: BoardProjectionMode,
    pub scope: BoardScopeRef,
    pub scoped_project: Option<ProjectScopeId>,
    pub can_query_foreign_project_scope: bool,
    pub can_see_foreign_projects: bool,
    pub section: BoardSectionFilter,
    pub need_overview: bool,
    pub need_board: bool,
    pub need_members: bool,
    pub need_graph: bool,
    pub root_task_id: Option<String>,
    pub viewer_agent_key: String,
    pub boot_check: bool,
    pub include_tickets: bool,
    pub tasks_version: u64,
    pub history_limit: usize,
    pub history_offset: usize,
    pub done_limit: usize,
    pub done_offset: usize,
    pub deliverables_limit: usize,
    pub goal_stage: String,
    pub authoritative_status: AuthoritativeStatusProjection,
    pub global_live_count: usize,
    pub global_waiting_count: usize,
    pub active_project_count: usize,
    pub lane_counts: ProjectedBoardLaneCounts,
    pub center_counts: ProjectedCenterBoardCounts,
    pub in_flight_ticket_ids: Vec<String>,
    pub projected_tasks: Vec<ProjectedTaskBoardFacts>,
}

// ---------------------------------------------------------------------------
// 2. S11BugViewProjection ports
// ---------------------------------------------------------------------------

/// Per-project auto-dispatch gate facts entering `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugProjectDispatchGateInput {
    pub project_id: String,
    pub enabled: bool,
    pub in_progress: usize,
    pub open_count: usize,
    pub pending_triage: usize,
    pub effective_target: usize,
    pub cooldown_remaining_secs: u64,
}

/// Derived auto-dispatch gate status emitted by `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBugDispatchGateStatus {
    pub project_id: String,
    pub phase: String,
    pub label: String,
    pub enabled: bool,
    pub in_progress: usize,
    pub open_count: usize,
    pub pending_triage: usize,
    pub effective_target: usize,
    pub cooldown_remaining_secs: u64,
}

/// Cold read-only Bug/Feature & gate snapshot injected via `&BugViewProjectionContext` into `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BugViewProjectionContext {
    pub bugs: Vec<BugRecord>,
    pub project_gates: Vec<BugProjectDispatchGateInput>,
}

/// Raw read-model request entering `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugViewProjectionRequest {
    pub project_id: Option<String>,
    pub kind_filter: Option<BugKind>,
    pub include_closed: bool,
    pub status_group: Option<String>,
    pub query: String,
    pub limit: Option<usize>,
    pub offset: usize,
}

/// Port emitted by `ValidateBugViewInputs` after normalizing scope, query, and pagination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBugViewInputs {
    pub project: Option<ProjectScopeId>,
    pub kind_filter: Option<BugKind>,
    pub include_closed: bool,
    pub status_group: Option<String>,
    pub query: String,
    pub limit: Option<usize>,
    pub offset: usize,
}

/// Read-model representation of one `BugOp` capability derived from `BugRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBugOpCapability {
    pub op: &'static str,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One projected Bug/Feature item with preserved persisted status and derived FSM capabilities.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBugViewItem {
    pub bug: BugRecord,
    pub normalized_severity: String,
    pub severity_rank: u8,
    pub can_dispatch_ticket: bool,
    pub can_start_progress: bool,
    pub can_resolve: bool,
    pub can_close: bool,
    pub can_reopen: bool,
    pub operations: Vec<ProjectedBugOpCapability>,
}

/// Status counts across matched Bug/Feature records (before pagination).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBugViewCounts {
    pub total: usize,
    pub open: usize,
    pub in_progress: usize,
    pub reopened: usize,
    pub resolved: usize,
    pub closed: usize,
    pub unknown: usize,
}

/// Admitted Bug/Feature read-model projection emitted by `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmittedBugViewProjection {
    pub project: Option<ProjectScopeId>,
    pub kind_filter: Option<BugKind>,
    pub include_closed: bool,
    pub query: String,
    pub total_matched: usize,
    pub has_more: bool,
    pub counts: ProjectedBugViewCounts,
    pub items: Vec<ProjectedBugViewItem>,
    pub dispatch_gates: Vec<ProjectedBugDispatchGateStatus>,
}

/// Cold read-only runtime state injected into `S11_DEAD_UPSTREAM_AUDIT_PROJECTION` via `&Context`.
pub struct DeadUpstreamAuditProjectionContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub active_ids: &'a HashSet<String>,
}

/// Hot input request for `S11_DEAD_UPSTREAM_AUDIT_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadUpstreamAuditProjectionRequest {
    pub project_id: String,
    pub dead_node_ids: Vec<String>,
}

/// Compact body of one dead-upstream audit status projection (boxed inside `DeadUpstreamAuditProjection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadUpstreamAuditProjectionBody {
    pub audit_task_id: String,
    pub audit_agent_key: String,
    pub audit_owner_label: &'static str,
    pub audit_status: TaskStatus,
    pub audit_summary: String,
    pub phase: &'static str,
    pub phase_label: &'static str,
    pub badge_cls: &'static str,
    pub cta_label: &'static str,
    pub step1_cls: &'static str,
    pub step2_cls: &'static str,
    pub is_live: bool,
    pub covered_dead_task_ids: Vec<String>,
    pub cleanup_task_id: Option<String>,
    pub cleanup_agent_key: Option<String>,
    pub cleanup_owner_label: Option<&'static str>,
    pub cleanup_status: Option<TaskStatus>,
    pub cleanup_summary: Option<String>,
    pub updated_at: String,
}

/// Typed, compact dead-upstream audit status projection (`<= 128B` boxed port; consumed directly by Graph HTTP & UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct DeadUpstreamAuditProjection(pub Box<DeadUpstreamAuditProjectionBody>);

impl DeadUpstreamAuditProjection {
    pub fn new(body: DeadUpstreamAuditProjectionBody) -> Self {
        Self(Box::new(body))
    }
}

impl Deref for DeadUpstreamAuditProjection {
    type Target = DeadUpstreamAuditProjectionBody;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for DeadUpstreamAuditProjection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Typed Graph projection output returned by `S11_DEAD_UPSTREAM_AUDIT_PROJECTION`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadUpstreamGraphAuditView {
    pub project_audit: Option<DeadUpstreamAuditProjection>,
    pub node_audits: BTreeMap<String, DeadUpstreamAuditProjection>,
}


// ---------------------------------------------------------------------------
// Shared S11 Runtime & Session Read-Model Domain Records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct FoldedChatSnapshot {
    pub tail_entries: Vec<JournalEntry>,
    pub total_effective_len: usize,
    pub first_seq: u64,
    pub latest_seq: u64,
    pub latest_rollback_seq: u64,
    pub session_boundary_ts: Option<String>,
    pub timeline_cutoff_ts: Option<String>,
    pub entries_fingerprint_hash: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLiveStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub model_calls: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallChainStallDiagnosis {
    pub suspected: bool,
    pub threshold_secs: u64,
    pub chain_last_activity_at: String,
    pub chain_idle_secs: u64,
    pub stalled_task_id: String,
    pub stalled_title: String,
    pub stalled_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_role: Option<String>,
    pub stalled_status: String,
    pub stalled_since: String,
    pub stalled_idle_secs: u64,
    pub stuck_step: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain_path: Vec<String>,
    pub superior_target: String,
    pub explicit_target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNode {
    pub key: String,
    pub role: String,
    pub name: String,
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_status: Option<AgentRuntimeStatus>,
    #[serde(default)]
    pub live_task_count: usize,
    pub report_channel: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default, rename = "nameLocked")]
    pub name_locked: bool,
    #[serde(default)]
    pub live_task_count: usize,
    #[serde(default = "default_proj_true")]
    pub high_concurrency: bool,
    #[serde(default = "default_proj_max")]
    pub max_concurrency: usize,
    #[serde(default)]
    pub auto_audit_enabled: bool,
    #[serde(default = "default_auto_audit_bug_threshold")]
    pub auto_audit_bug_threshold: usize,
    #[serde(default)]
    pub auto_dispatch_bugs_enabled: bool,
    #[serde(default = "default_auto_dispatch_idle_threshold")]
    pub auto_dispatch_idle_threshold: usize,
    #[serde(default = "default_auto_dispatch_cooldown_secs")]
    pub auto_dispatch_cooldown_secs: u64,
    #[serde(default)]
    pub todos: Vec<String>,
    #[serde(default)]
    pub tickets: Vec<String>,
    #[serde(default)]
    pub bugs: Vec<String>,
    #[serde(default)]
    pub agents: Vec<AgentNode>,
}

fn default_proj_true() -> bool {
    true
}
fn default_proj_max() -> usize {
    8
}
fn default_auto_audit_bug_threshold() -> usize {
    2
}
fn default_auto_dispatch_idle_threshold() -> usize {
    10
}
fn default_auto_dispatch_cooldown_secs() -> u64 {
    300
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRegistry {
    #[serde(default)]
    pub global_projects: Vec<ProjectNode>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceNode>,
}

#[derive(Debug, Clone, Default)]
pub struct TaskConclusionMeta {
    pub task_title: String,
    pub task_outcome: String,
    pub delivery_outcome: Option<String>,
    pub conclusion_summary: Option<String>,
    pub delegated_steps: Vec<Value>,
    pub checkpoint_id: Option<String>,
    pub owner_epoch: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_scope_ref_validates_non_empty_caller_and_resolves_role() {
        assert!(BoardScopeRef::new("   ", None).is_err());
        let proj = ProjectScopeId::parse("proj-s11").unwrap();
        let scope = BoardScopeRef::new(" proj-s11:explicit ", Some(proj)).unwrap();
        assert_eq!(scope.caller_agent_key(), "proj-s11:explicit");
        assert_eq!(scope.caller_role(), ConsoleAgentRole::Explicit);
        assert_eq!(
            scope.requested_project().map(ProjectScopeId::as_str),
            Some("proj-s11")
        );

        let ceo_scope = BoardScopeRef::new("global:ceo", None).unwrap();
        assert_eq!(ceo_scope.caller_role(), ConsoleAgentRole::Ceo);
    }

    #[test]
    fn board_section_and_lane_kinds_serialize_canonically() {
        assert_eq!(BoardSectionFilter::default().as_str(), "all");
        assert_eq!(BoardSectionFilter::Graph.as_str(), "graph");
        assert_eq!(ProjectedBoardLaneKind::ReadyForReview.as_str(), "ready_for_review");
        assert_eq!(ProjectedCenterColumnKind::PendingReview.as_str(), "pending_review");
    }

    #[test]
    fn hot_ports_are_compact_without_heavy_context_collections() {
        let board_req = std::mem::size_of::<BoardProjectionRequest>();
        let board_val = std::mem::size_of::<ValidatedBoardProjectionScope>();
        let bug_req = std::mem::size_of::<BugViewProjectionRequest>();
        let bug_val = std::mem::size_of::<ValidatedBugViewInputs>();
        println!(
            "S11 sizes: BoardProjectionRequest={board_req}, ValidatedBoardProjectionScope={board_val}, BugViewProjectionRequest={bug_req}, ValidatedBugViewInputs={bug_val}"
        );
        assert!(board_req <= 200, "BoardProjectionRequest={board_req}");
        assert!(board_val <= 200, "ValidatedBoardProjectionScope={board_val}");
        assert!(bug_req <= 128, "BugViewProjectionRequest={bug_req}");
        assert!(bug_val <= 128, "ValidatedBugViewInputs={bug_val}");
        let dead_req = std::mem::size_of::<DeadUpstreamAuditProjectionRequest>();
        let dead_proj = std::mem::size_of::<DeadUpstreamAuditProjection>();
        let dead_view = std::mem::size_of::<DeadUpstreamGraphAuditView>();
        assert!(dead_req <= 128, "DeadUpstreamAuditProjectionRequest={dead_req}");
        assert!(dead_proj <= 128, "DeadUpstreamAuditProjection={dead_proj}");
        assert!(dead_view <= 128, "DeadUpstreamGraphAuditView={dead_view}");
    }
}
