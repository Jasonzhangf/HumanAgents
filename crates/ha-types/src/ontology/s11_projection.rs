//! Strongly-typed L3 Peripheral read-model domain ports for Subject `S11_PROJECTION`
//! (`s11_board_projection` and `s11_bug_view_projection`).
//!
//! Zero filesystem or network IO; zero Envelope/Observation wrapper types.

use std::sync::Arc;
use super::{non_empty, ProjectScopeId, SubjectMintSeal};
use crate::{
    AgentRuntimeStatus, BugKind, BugRecord, ConsoleAgentRole, JournalEntry, SubagentRole,
    TaskSnapshot, TaskStatus, TicketRecord,
};
use serde_json::Value;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Global summary slice inside `AuthoritativeStatusProjection`.
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GlobalStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub active_project_count: usize,
}

/// Navigation for an active inference, independent of the bounded task list.
/// An intake runs in the agent session before it has a task.
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningTarget {
    pub agent_key: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub subagent_role: Option<SubagentRole>,
}

/// Per-project status slice inside `AuthoritativeStatusProjection`.
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub is_busy: bool,
    pub reasoning_tasks: Vec<ReasoningTarget>,
}

/// Per-agent status slice inside `AuthoritativeStatusProjection`.
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AuthoritativeStatusProjection {
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    tasks_version: u64,
    global: GlobalStatusProjection,
    projects: BTreeMap<String, ProjectStatusProjection>,
    agents: BTreeMap<String, AgentStatusProjection>,
}

impl AuthoritativeStatusProjection {
    pub fn mint(
        _seal: SubjectMintSeal,
        tasks_version: u64,
        global: GlobalStatusProjection,
        projects: BTreeMap<String, ProjectStatusProjection>,
        agents: BTreeMap<String, AgentStatusProjection>,
    ) -> Self {
        Self {
            tasks_version,
            global,
            projects,
            agents,
        }
    }

    pub fn tasks_version(&self) -> u64 {
        self.tasks_version
    }

    pub fn global(&self) -> &GlobalStatusProjection {
        &self.global
    }

    pub fn projects(&self) -> &BTreeMap<String, ProjectStatusProjection> {
        &self.projects
    }

    pub fn agents(&self) -> &BTreeMap<String, AgentStatusProjection> {
        &self.agents
    }

    pub fn into_parts(
        self,
    ) -> (
        u64,
        GlobalStatusProjection,
        BTreeMap<String, ProjectStatusProjection>,
        BTreeMap<String, AgentStatusProjection>,
    ) {
        (self.tasks_version, self.global, self.projects, self.agents)
    }
}

/// Active intake session fact passed into `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveIntakeProjectionInput {
    pub project_id: String,
    pub agent_key: String,
}

/// Read-model target mode entering `S11_BOARD_PROJECTION`.
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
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
    pub pending_managed_exec_task_counts: BTreeMap<String, usize>,
    pub active_intakes: Vec<ActiveIntakeProjectionInput>,
    pub tasks: Vec<TaskSnapshot>,
    pub tickets: Vec<TicketRecord>,
    pub design_paused_count: usize,
    pub caller_agent_key: String,
    pub project_id: Option<String>,
    pub root_task_id: Option<String>,
    pub viewer_agent_key: Option<String>,
    pub section: Option<String>,
}

/// Compact hot-port read-model request (`<= 64B`) entering `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardProjectionRequest {
    pub mode: BoardProjectionMode,
    pub boot_check: bool,
    pub include_tickets: bool,
    pub history_limit: Option<u32>,
    pub history_offset: u32,
    pub done_limit: Option<u32>,
    pub done_offset: u32,
    pub deliverables_limit: Option<u32>,
}

/// Inputs for minting a `ValidatedBoardProjectionScope` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBoardProjectionScopeInput {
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

/// Port emitted by `ValidateBoardProjectionScope` after validating caller scope,
/// visibility boundaries, section routing, and pagination bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBoardProjectionScope {
    mode: BoardProjectionMode,
    scope: BoardScopeRef,
    scoped_project: Option<ProjectScopeId>,
    can_query_foreign_project_scope: bool,
    can_see_foreign_projects: bool,
    section: BoardSectionFilter,
    need_overview: bool,
    need_board: bool,
    need_members: bool,
    need_graph: bool,
    root_task_id: Option<String>,
    viewer_agent_key: String,
    boot_check: bool,
    include_tickets: bool,
    history_limit: usize,
    history_offset: usize,
    done_limit: usize,
    done_offset: usize,
    deliverables_limit: usize,
}

impl ValidatedBoardProjectionScope {
    pub fn mint(_seal: SubjectMintSeal, input: ValidatedBoardProjectionScopeInput) -> Self {
        Self {
            mode: input.mode,
            scope: input.scope,
            scoped_project: input.scoped_project,
            can_query_foreign_project_scope: input.can_query_foreign_project_scope,
            can_see_foreign_projects: input.can_see_foreign_projects,
            section: input.section,
            need_overview: input.need_overview,
            need_board: input.need_board,
            need_members: input.need_members,
            need_graph: input.need_graph,
            root_task_id: input.root_task_id,
            viewer_agent_key: input.viewer_agent_key,
            boot_check: input.boot_check,
            include_tickets: input.include_tickets,
            history_limit: input.history_limit,
            history_offset: input.history_offset,
            done_limit: input.done_limit,
            done_offset: input.done_offset,
            deliverables_limit: input.deliverables_limit,
        }
    }

    pub fn into_parts(self) -> ValidatedBoardProjectionScopeInput {
        ValidatedBoardProjectionScopeInput {
            mode: self.mode,
            scope: self.scope,
            scoped_project: self.scoped_project,
            can_query_foreign_project_scope: self.can_query_foreign_project_scope,
            can_see_foreign_projects: self.can_see_foreign_projects,
            section: self.section,
            need_overview: self.need_overview,
            need_board: self.need_board,
            need_members: self.need_members,
            need_graph: self.need_graph,
            root_task_id: self.root_task_id,
            viewer_agent_key: self.viewer_agent_key,
            boot_check: self.boot_check,
            include_tickets: self.include_tickets,
            history_limit: self.history_limit,
            history_offset: self.history_offset,
            done_limit: self.done_limit,
            done_offset: self.done_offset,
            deliverables_limit: self.deliverables_limit,
        }
    }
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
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
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedCenterBoardCounts {
    pub pending: usize,
    pub in_progress: usize,
    pub pending_review: usize,
    pub done: usize,
}

/// Inputs for minting an `AdmittedBoardProjection` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedBoardProjectionInput {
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

/// Admitted read-model board projection plan emitted by `S11_BOARD_PROJECTION`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedBoardProjection {
    mode: BoardProjectionMode,
    scope: BoardScopeRef,
    scoped_project: Option<ProjectScopeId>,
    can_query_foreign_project_scope: bool,
    can_see_foreign_projects: bool,
    section: BoardSectionFilter,
    need_overview: bool,
    need_board: bool,
    need_members: bool,
    need_graph: bool,
    root_task_id: Option<String>,
    viewer_agent_key: String,
    boot_check: bool,
    include_tickets: bool,
    tasks_version: u64,
    history_limit: usize,
    history_offset: usize,
    done_limit: usize,
    done_offset: usize,
    deliverables_limit: usize,
    goal_stage: String,
    authoritative_status: AuthoritativeStatusProjection,
    global_live_count: usize,
    global_waiting_count: usize,
    active_project_count: usize,
    lane_counts: ProjectedBoardLaneCounts,
    center_counts: ProjectedCenterBoardCounts,
    in_flight_ticket_ids: Vec<String>,
    projected_tasks: Vec<ProjectedTaskBoardFacts>,
}

impl AdmittedBoardProjection {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedBoardProjectionInput) -> Self {
        Self {
            mode: input.mode,
            scope: input.scope,
            scoped_project: input.scoped_project,
            can_query_foreign_project_scope: input.can_query_foreign_project_scope,
            can_see_foreign_projects: input.can_see_foreign_projects,
            section: input.section,
            need_overview: input.need_overview,
            need_board: input.need_board,
            need_members: input.need_members,
            need_graph: input.need_graph,
            root_task_id: input.root_task_id,
            viewer_agent_key: input.viewer_agent_key,
            boot_check: input.boot_check,
            include_tickets: input.include_tickets,
            tasks_version: input.tasks_version,
            history_limit: input.history_limit,
            history_offset: input.history_offset,
            done_limit: input.done_limit,
            done_offset: input.done_offset,
            deliverables_limit: input.deliverables_limit,
            goal_stage: input.goal_stage,
            authoritative_status: input.authoritative_status,
            global_live_count: input.global_live_count,
            global_waiting_count: input.global_waiting_count,
            active_project_count: input.active_project_count,
            lane_counts: input.lane_counts,
            center_counts: input.center_counts,
            in_flight_ticket_ids: input.in_flight_ticket_ids,
            projected_tasks: input.projected_tasks,
        }
    }

    pub fn mode(&self) -> BoardProjectionMode { self.mode }
    pub fn scope(&self) -> &BoardScopeRef { &self.scope }
    pub fn scoped_project(&self) -> Option<&ProjectScopeId> { self.scoped_project.as_ref() }
    pub fn can_query_foreign_project_scope(&self) -> bool { self.can_query_foreign_project_scope }
    pub fn can_see_foreign_projects(&self) -> bool { self.can_see_foreign_projects }
    pub fn section(&self) -> BoardSectionFilter { self.section }
    pub fn need_overview(&self) -> bool { self.need_overview }
    pub fn need_board(&self) -> bool { self.need_board }
    pub fn need_members(&self) -> bool { self.need_members }
    pub fn need_graph(&self) -> bool { self.need_graph }
    pub fn root_task_id(&self) -> Option<&str> { self.root_task_id.as_deref() }
    pub fn viewer_agent_key(&self) -> &str { &self.viewer_agent_key }
    pub fn boot_check(&self) -> bool { self.boot_check }
    pub fn include_tickets(&self) -> bool { self.include_tickets }
    pub fn tasks_version(&self) -> u64 { self.tasks_version }
    pub fn history_limit(&self) -> usize { self.history_limit }
    pub fn history_offset(&self) -> usize { self.history_offset }
    pub fn done_limit(&self) -> usize { self.done_limit }
    pub fn done_offset(&self) -> usize { self.done_offset }
    pub fn deliverables_limit(&self) -> usize { self.deliverables_limit }
    pub fn goal_stage(&self) -> &str { &self.goal_stage }
    pub fn authoritative_status(&self) -> &AuthoritativeStatusProjection { &self.authoritative_status }
    pub fn global_live_count(&self) -> usize { self.global_live_count }
    pub fn global_waiting_count(&self) -> usize { self.global_waiting_count }
    pub fn active_project_count(&self) -> usize { self.active_project_count }
    pub fn lane_counts(&self) -> &ProjectedBoardLaneCounts { &self.lane_counts }
    pub fn center_counts(&self) -> &ProjectedCenterBoardCounts { &self.center_counts }
    pub fn in_flight_ticket_ids(&self) -> &[String] { &self.in_flight_ticket_ids }
    pub fn projected_tasks(&self) -> &[ProjectedTaskBoardFacts] { &self.projected_tasks }

    pub fn into_authoritative_status(self) -> AuthoritativeStatusProjection {
        self.authoritative_status
    }

    pub fn into_parts(self) -> AdmittedBoardProjectionInput {
        AdmittedBoardProjectionInput {
            mode: self.mode,
            scope: self.scope,
            scoped_project: self.scoped_project,
            can_query_foreign_project_scope: self.can_query_foreign_project_scope,
            can_see_foreign_projects: self.can_see_foreign_projects,
            section: self.section,
            need_overview: self.need_overview,
            need_board: self.need_board,
            need_members: self.need_members,
            need_graph: self.need_graph,
            root_task_id: self.root_task_id,
            viewer_agent_key: self.viewer_agent_key,
            boot_check: self.boot_check,
            include_tickets: self.include_tickets,
            tasks_version: self.tasks_version,
            history_limit: self.history_limit,
            history_offset: self.history_offset,
            done_limit: self.done_limit,
            done_offset: self.done_offset,
            deliverables_limit: self.deliverables_limit,
            goal_stage: self.goal_stage,
            authoritative_status: self.authoritative_status,
            global_live_count: self.global_live_count,
            global_waiting_count: self.global_waiting_count,
            active_project_count: self.active_project_count,
            lane_counts: self.lane_counts,
            center_counts: self.center_counts,
            in_flight_ticket_ids: self.in_flight_ticket_ids,
            projected_tasks: self.projected_tasks,
        }
    }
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

/// Compact hot-port read-model request (`<= 64B`) entering `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugViewProjectionRequest<'a> {
    pub project_id: Option<&'a str>,
    pub status_group: Option<&'a str>,
    pub query: &'a str,
    pub limit: Option<u32>,
    pub offset: u32,
    pub kind_filter: Option<BugKind>,
    pub include_closed: bool,
}

/// Inputs for minting a `ValidatedBugViewInputs` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBugViewInput {
    pub project: Option<ProjectScopeId>,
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
    project: Option<ProjectScopeId>,
    kind_filter: Option<BugKind>,
    include_closed: bool,
    status_group: Option<String>,
    query: String,
    limit: Option<usize>,
    offset: usize,
}

impl ValidatedBugViewInputs {
    pub fn mint(_seal: SubjectMintSeal, input: ValidatedBugViewInput) -> Self {
        Self {
            project: input.project,
            kind_filter: input.kind_filter,
            include_closed: input.include_closed,
            status_group: input.status_group,
            query: input.query,
            limit: input.limit,
            offset: input.offset,
        }
    }

    pub fn into_parts(self) -> ValidatedBugViewInput {
        ValidatedBugViewInput {
            project: self.project,
            kind_filter: self.kind_filter,
            include_closed: self.include_closed,
            status_group: self.status_group,
            query: self.query,
            limit: self.limit,
            offset: self.offset,
        }
    }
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

/// Inputs for minting an `AdmittedBugViewProjection` inside `ha-operators/src/subjects/`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedBugViewProjectionInput {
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

/// Admitted Bug/Feature read-model projection emitted by `S11_BUG_VIEW_PROJECTION`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmittedBugViewProjection {
    project: Option<ProjectScopeId>,
    kind_filter: Option<BugKind>,
    include_closed: bool,
    query: String,
    total_matched: usize,
    has_more: bool,
    counts: ProjectedBugViewCounts,
    items: Vec<ProjectedBugViewItem>,
    dispatch_gates: Vec<ProjectedBugDispatchGateStatus>,
}

impl AdmittedBugViewProjection {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedBugViewProjectionInput) -> Self {
        Self {
            project: input.project,
            kind_filter: input.kind_filter,
            include_closed: input.include_closed,
            query: input.query,
            total_matched: input.total_matched,
            has_more: input.has_more,
            counts: input.counts,
            items: input.items,
            dispatch_gates: input.dispatch_gates,
        }
    }

    pub fn project(&self) -> Option<&ProjectScopeId> { self.project.as_ref() }
    pub fn kind_filter(&self) -> Option<&BugKind> { self.kind_filter.as_ref() }
    pub fn include_closed(&self) -> bool { self.include_closed }
    pub fn query(&self) -> &str { &self.query }
    pub fn total_matched(&self) -> usize { self.total_matched }
    pub fn has_more(&self) -> bool { self.has_more }
    pub fn counts(&self) -> &ProjectedBugViewCounts { &self.counts }
    pub fn items(&self) -> &[ProjectedBugViewItem] { &self.items }
    pub fn dispatch_gates(&self) -> &[ProjectedBugDispatchGateStatus] { &self.dispatch_gates }

    pub fn into_parts(self) -> AdmittedBugViewProjectionInput {
        AdmittedBugViewProjectionInput {
            project: self.project,
            kind_filter: self.kind_filter,
            include_closed: self.include_closed,
            query: self.query,
            total_matched: self.total_matched,
            has_more: self.has_more,
            counts: self.counts,
            items: self.items,
            dispatch_gates: self.dispatch_gates,
        }
    }
}

/// Cold read-only runtime state injected into `S11_DEAD_UPSTREAM_AUDIT_PROJECTION` via `&Context`.
pub struct DeadUpstreamAuditProjectionContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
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
pub struct DeadUpstreamAuditProjection(Box<DeadUpstreamAuditProjectionBody>);

impl DeadUpstreamAuditProjection {
    pub fn new(body: DeadUpstreamAuditProjectionBody) -> Self {
        Self(Box::new(body))
    }

    pub fn body(&self) -> &DeadUpstreamAuditProjectionBody {
        &self.0
    }

    pub fn body_mut(&mut self) -> &mut DeadUpstreamAuditProjectionBody {
        &mut self.0
    }

    pub fn into_body(self) -> Box<DeadUpstreamAuditProjectionBody> {
        self.0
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveToolPhase {
    Running,
    Ok,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveToolStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub tool: String,
    pub raw_tool: String,
    pub phase: LiveToolPhase,
    pub intent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_delta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneKind {
    Problem,
    Active,
    Handoff,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskMilestoneProjection {
    pub kind: MilestoneKind,
    pub priority: u8,
    pub headline: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_prose: Option<String>,
    #[serde(default)]
    pub has_full_result: bool,
    pub updated_at: String,
}

fn serialize_opt_tenths_as_f64<S>(val: &Option<u16>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match val {
        Some(t) => serializer.serialize_f64(f64::from(*t) / 10.0),
        None => serializer.serialize_none(),
    }
}

fn deserialize_opt_tenths_from_f64<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<f64>::deserialize(deserializer)?;
    Ok(opt.map(|v| (v.clamp(0.0, 100.0) * 10.0).round() as u16))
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
    #[serde(default)]
    pub last_request_input_tokens: u64,
    #[serde(default)]
    pub last_request_output_tokens: u64,
    #[serde(default)]
    pub last_request_cached_input_tokens: u64,
    #[serde(default)]
    pub last_request_latency_ms: u64,
    #[serde(default)]
    pub total_latency_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(
        default,
        rename = "cacheHitRate",
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_tenths_as_f64",
        deserialize_with = "deserialize_opt_tenths_from_f64"
    )]
    pub cache_hit_rate_tenths: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_call_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<LiveToolStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<LiveToolStep>,
}

impl TaskLiveStats {
    pub fn recompute_cache_hit_rate(&mut self) {
        self.cache_hit_rate_tenths = if self.input_tokens > 0 {
            let pct = ((self.cached_input_tokens as f64 / self.input_tokens as f64) * 1000.0)
                .round()
                .clamp(0.0, 1000.0);
            Some(pct as u16)
        } else {
            None
        };
    }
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
    #[serde(default)]
    pub name_locked: bool,
    #[serde(default)]
    pub is_self_source: bool,
    #[serde(default)]
    pub live_task_count: usize,
    #[serde(default = "default_proj_true")]
    pub high_concurrency: bool,
    #[serde(default = "default_proj_max")]
    pub max_concurrency: usize,
    #[serde(default)]
    pub berserk_mode: bool,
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

