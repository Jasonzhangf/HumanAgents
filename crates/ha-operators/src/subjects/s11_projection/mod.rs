// @chip:circuit-pure
//! S11 Projection (`S11_PROJECTION`, layer `L3Peripheral` read-model):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S11 read-model subject:
//! - `S11_BOARD_PROJECTION`: `ValidateBoardProjectionScope -> EvaluateBoardProjection`
//!   -> `AdmittedBoardProjection`
//! - `S11_BUG_VIEW_PROJECTION`: `ValidateBugViewInputs -> EvaluateBugViewProjection`
//!   -> `AdmittedBugViewProjection`
//!
//! All discrete decisions compose the existing authoritative operators and tables:
//! `lookup_scope_visibility`, `resolve_effective_task_status`, `resolve_waiting_semantic_stage`,
//! `resolve_task_semantic_stage`, `classify_board_lane`, `evaluate_project_center_board_column`,
//! `evaluate_project_goal_stage`, `project_authoritative_status_snapshot_with_active`,
//! `enabled_bug_operations`, `is_bug_op_enabled`, `evaluate_bug_dispatch_gate`,
//! `search_bugs_scored`, `bug_severity_rank`, and `appsdk_table_engine::find_rule`.
//! Zero filesystem/network IO, zero wall-clock/RNG side effects, zero Envelope/Observation wrappers.

pub mod projection_op;
pub mod status_projection_op;
pub mod s11_runtime_projection_plan;
pub mod s11_session_live_projection;


use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::shared_chips::{
    shared_actor_role_identity, shared_task_in_project_scope, shared_task_lifecycle_flags,
};
use crate::bug_op::{bug_severity_rank, normalize_bug_severity, search_bugs_scored};
use crate::fsm::{
    classify_board_lane, enabled_bug_operations, evaluate_bug_dispatch_gate, is_bug_op_enabled,
    lookup_scope_visibility, BoardLane, BugDispatchGateFacts, BugOp,
};
use crate::project_center_op::{
    evaluate_project_center_board_column, evaluate_project_goal_stage,
    find_cleanup_task_for_dead_audit, project_dead_upstream_audit_entry, task_awaits_review,
    task_has_ever_run, ProjectCenterBoardColumnFacts, ProjectGoalStageFacts,
};
pub use crate::project_center_op::ProjectCenterBoardColumn;
use crate::status_projection_op::{
    is_attention_task_status, is_execution_active_task_status, project_authoritative_status_snapshot_with_active,
    resolve_effective_task_status,
};
use ha_types::{
    __mint_seal, canonical_project_id, default_explicit_agent_for_project, is_global_project,
    project_id_from_agent_key, AdmittedBoardProjection, AdmittedBoardProjectionInput,
    AdmittedBugViewProjection, AdmittedBugViewProjectionInput, AgentRuntimeStatus,
    AuthoritativeStatusProjection, BoardProjectionContext, BoardProjectionMode,
    BoardProjectionRequest, BoardScopeRef, BoardSectionFilter, BugRecord, BugStatus,
    BugViewProjectionContext, BugViewProjectionRequest, DeadUpstreamAuditProjectionContext,
    DeadUpstreamAuditProjectionRequest, DeadUpstreamGraphAuditView,
    DispatchPurposeKind, ProjectScopeId, ProjectedBoardLaneCounts, ProjectedBoardLaneKind,
    ProjectedBugDispatchGateStatus, ProjectedBugOpCapability, ProjectedBugViewCounts,
    ProjectedBugViewItem, ProjectedCenterBoardCounts, ProjectedCenterColumnKind,
    ProjectedTaskBoardFacts, ReasoningTarget, TaskSnapshot, TaskStage, TaskStatus,
    ValidatedBoardProjectionScope, ValidatedBoardProjectionScopeInput, ValidatedBugViewInput,
    ValidatedBugViewInputs, DEFAULT_CEO_AGENT_KEY,
};
pub use super::s11_project_center::*;
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, fold, logic, mux};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardSectionRoutingRow {
    pub wire: &'static str,
    pub section: BoardSectionFilter,
    pub need_overview: bool,
    pub need_board: bool,
    pub need_members: bool,
    pub need_graph: bool,
}

// @table:decisions module=s11_projection object=BoardSectionRouting
const BOARD_SECTION_ROUTING_TABLE: &[BoardSectionRoutingRow] = &[
    BoardSectionRoutingRow {
        wire: "overview",
        section: BoardSectionFilter::Overview,
        need_overview: true,
        need_board: false,
        need_members: false,
        need_graph: false,
    },
    BoardSectionRoutingRow {
        wire: "board",
        section: BoardSectionFilter::Board,
        need_overview: false,
        need_board: true,
        need_members: false,
        need_graph: false,
    },
    BoardSectionRoutingRow {
        wire: "members",
        section: BoardSectionFilter::Members,
        need_overview: false,
        need_board: false,
        need_members: true,
        need_graph: false,
    },
    BoardSectionRoutingRow {
        wire: "graph",
        section: BoardSectionFilter::Graph,
        need_overview: false,
        need_board: false,
        need_members: false,
        need_graph: true,
    },
    BoardSectionRoutingRow {
        wire: "all",
        section: BoardSectionFilter::All,
        need_overview: true,
        need_board: true,
        need_members: true,
        need_graph: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TaskRuntimeStatusProjectionRow {
    is_active: bool,
    waiting_on_timer: bool,
    is_queued: bool,
    is_hold_state: bool,
    runtime_status: AgentRuntimeStatus,
}

/// Projects `AgentRuntimeStatus` strictly from `TASK_RUNTIME_STATUS_PROJECTION_TABLE`
/// (shared by both `s11_projection` and `ha-runtime::projection`).
pub fn project_task_runtime_status(
    is_active: bool,
    waiting_on_timer: bool,
    is_queued: bool,
    is_hold_state: bool,
) -> Result<AgentRuntimeStatus, String> {
    appsdk_table_engine::find_rule(
        TASK_RUNTIME_STATUS_PROJECTION_TABLE,
        |r| {
            r.is_active == is_active
                && r.waiting_on_timer == waiting_on_timer
                && r.is_queued == is_queued
                && r.is_hold_state == is_hold_state
        },
    )
    .map_err(str::to_string)?
    .map(|r| r.runtime_status)
    .ok_or_else(|| "TASK_RUNTIME_STATUS_PROJECTION_TABLE missing rule".to_string())
}

// @table:decisions module=s11_projection object=TaskRuntimeStatusProjection
const TASK_RUNTIME_STATUS_PROJECTION_TABLE: &[TaskRuntimeStatusProjectionRow] = &[
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: false,
        is_queued: false,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: false,
        is_queued: false,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: false,
        is_queued: true,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: false,
        is_queued: true,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: true,
        is_queued: false,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: true,
        is_queued: false,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: true,
        is_queued: true,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: true,
        waiting_on_timer: true,
        is_queued: true,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Busy,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: true,
        is_queued: false,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: true,
        is_queued: false,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: true,
        is_queued: true,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: true,
        is_queued: true,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: false,
        is_queued: true,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: false,
        is_queued: true,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: false,
        is_queued: false,
        is_hold_state: true,
        runtime_status: AgentRuntimeStatus::Idle,
    },
    TaskRuntimeStatusProjectionRow {
        is_active: false,
        waiting_on_timer: false,
        is_queued: false,
        is_hold_state: false,
        runtime_status: AgentRuntimeStatus::Offline,
    },
];

fn map_board_lane(lane: BoardLane) -> ProjectedBoardLaneKind {
    mux::mux2(
        cmp::eq(lane, BoardLane::Running),
        ProjectedBoardLaneKind::Running,
        mux::mux2(
            cmp::eq(lane, BoardLane::Waiting),
            ProjectedBoardLaneKind::Waiting,
            mux::mux2(
                cmp::eq(lane, BoardLane::ReadyForReview),
                ProjectedBoardLaneKind::ReadyForReview,
                mux::mux2(
                    cmp::eq(lane, BoardLane::Completed),
                    ProjectedBoardLaneKind::Completed,
                    ProjectedBoardLaneKind::Archived,
                ),
            ),
        ),
    )
}

fn map_center_column(col: ProjectCenterBoardColumn) -> ProjectedCenterColumnKind {
    mux::mux2(
        cmp::eq(col, ProjectCenterBoardColumn::Pending),
        ProjectedCenterColumnKind::Pending,
        mux::mux2(
            cmp::eq(col, ProjectCenterBoardColumn::InProgress),
            ProjectedCenterColumnKind::InProgress,
            mux::mux2(
                cmp::eq(col, ProjectCenterBoardColumn::PendingReview),
                ProjectedCenterColumnKind::PendingReview,
                ProjectedCenterColumnKind::Done,
            ),
        ),
    )
}

pub fn resolve_section_routing(raw: Option<&str>) -> Result<BoardSectionRoutingRow, String> {
    let normalized = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let key = normalized
        .as_deref()
        .and_then(|value| {
            appsdk_table_engine::find_rule(BOARD_SECTION_ROUTING_TABLE, |row| {
                row.wire.eq_ignore_ascii_case(value)
            })
            .ok()
            .flatten()
            .map(|row| row.wire)
        })
        .unwrap_or("all");
    appsdk_table_engine::find_rule(BOARD_SECTION_ROUTING_TABLE, |r| r.wire == key)
        .map_err(str::to_string)?
        .copied()
        .ok_or_else(|| format!("BOARD_SECTION_ROUTING_TABLE missing `{key}`"))
}

// ---------------------------------------------------------------------------
// 1. S11BoardProjectionChip:
//    ValidateBoardProjectionScope -> EvaluateBoardProjection -> AdmittedBoardProjection
// ---------------------------------------------------------------------------

/// Step 1 (`s11_board_projection`): validates caller scope, enforces cross-project
/// visibility via `lookup_scope_visibility`, and resolves section + pagination bounds.
fn validate_board_projection_scope(
    ctx: &BoardProjectionContext,
    req: BoardProjectionRequest,
) -> Result<ValidatedBoardProjectionScope, String> {
    let requested_project = ProjectScopeId::parse_optional(ctx.project_id.as_deref());
    let mode_uses_default_ceo = logic::or(
        cmp::eq(req.mode, BoardProjectionMode::AuthoritativeStatus),
        cmp::eq(req.mode, BoardProjectionMode::ProjectCenter),
    );
    let trimmed_caller = ctx.caller_agent_key.trim();
    let default_for_requested = requested_project
        .as_ref()
        .map(|pid| {
            mux::mux2_owned(
                is_global_project(pid.as_str()),
                DEFAULT_CEO_AGENT_KEY.to_string(),
                default_explicit_agent_for_project(pid.as_str()),
            )
        })
        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
    let caller_raw = mux::mux2_lazy(
        mode_uses_default_ceo,
        (),
        |_| {
            mux::mux2_owned(
                trimmed_caller.is_empty(),
                default_for_requested,
                trimmed_caller.to_string(),
            )
        },
        |_| ctx.caller_agent_key.clone(),
    );

    let scope = BoardScopeRef::new(&caller_raw, requested_project.clone())?;
    let vis = lookup_scope_visibility(scope.caller_role());
    let caller_proj = project_id_from_agent_key(scope.caller_agent_key());
    let caller_project_scope = logic::not(caller_proj.is_empty())
        .then(|| ProjectScopeId::parse(caller_proj))
        .transpose()?;

    let scoped_project = mux::mux2_lazy(
        vis.can_query_foreign_project_scope,
        (),
        |_| requested_project.clone(),
        |_| {
            caller_project_scope
                .clone()
                .or_else(|| requested_project.clone())
        },
    );

    let section_row = resolve_section_routing(ctx.section.as_deref())?;
    let root_task_id = ctx
        .root_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let default_viewer = scoped_project
        .as_ref()
        .map(|pid| {
            mux::mux2_owned(
                is_global_project(pid.as_str()),
                DEFAULT_CEO_AGENT_KEY.to_string(),
                default_explicit_agent_for_project(pid.as_str()),
            )
        })
        .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
    let viewer_agent_key = ctx
        .viewer_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_viewer);

    Ok(ValidatedBoardProjectionScope::mint(
        __mint_seal(),
        ValidatedBoardProjectionScopeInput {
            mode: req.mode,
            scope,
            scoped_project,
            can_query_foreign_project_scope: vis.can_query_foreign_project_scope,
            can_see_foreign_projects: vis.can_see_foreign_projects,
            section: section_row.section,
            need_overview: section_row.need_overview,
            need_board: section_row.need_board,
            need_members: section_row.need_members,
            need_graph: section_row.need_graph,
            root_task_id,
            viewer_agent_key,
            boot_check: req.boot_check,
            include_tickets: req.include_tickets,
            history_limit: (req.history_limit.unwrap_or(12) as usize).min(200),
            history_offset: req.history_offset as usize,
            done_limit: req
                .done_limit
                .map(|v| (v as usize).min(500))
                .unwrap_or(usize::MAX),
            done_offset: req.done_offset as usize,
            deliverables_limit: (req.deliverables_limit.unwrap_or(12) as usize).min(100),
        },
    ))
}

/// Step 2 (`s11_board_projection`): computes authoritative effective status, semantic stage,
/// board lane, Project Center board column, goal stage, and global live/waiting counts.
fn evaluate_board_projection(
    ctx: &BoardProjectionContext,
    validated: ValidatedBoardProjectionScope,
) -> Result<AdmittedBoardProjection, String> {
    let validated = validated.into_parts();
    let active_set: HashSet<String> = ctx.active_task_ids.iter().cloned().collect();
    let queued_set: HashSet<String> = ctx.queued_task_ids.iter().cloned().collect();
    let queued_deque: std::collections::VecDeque<String> =
        ctx.queued_task_ids.iter().cloned().collect();
    let tasks_arc_map: HashMap<String, std::sync::Arc<TaskSnapshot>> = ctx
        .tasks
        .iter()
        .cloned()
        .map(|t| (t.task_id.clone(), std::sync::Arc::new(t)))
        .collect();
    let timer_set: HashSet<String> = ctx.pending_timer_task_ids.iter().cloned().collect();
    let known_projects: HashSet<String> = ctx.known_project_ids.iter().cloned().collect();
    let known_agents: HashSet<String> = ctx.known_agent_keys.iter().cloned().collect();

    // Precompute live child / reviewer flags per parent using effective task statuses.
    let mut live_children_flags: HashMap<&str, (bool, bool)> = HashMap::new();
    for child in ctx.tasks.iter().filter(|child| !child.archived) {
        let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let eff = resolve_effective_task_status(
            child.status,
            active_set.contains(&child.task_id),
            queued_set.contains(&child.task_id),
        );
        let eff_flags = shared_task_lifecycle_flags(eff);
        let live_non_review = logic::and(
            eff_flags.is_live,
            cmp::ne(eff, TaskStatus::ReadyForReview),
        );
        mux::mux2_lazy(
            live_non_review,
            (),
            |_| {
                let entry = live_children_flags.entry(pid).or_insert((false, false));
                entry.0 = true;
                let child_role = shared_actor_role_identity(
                    child.agent_key.as_deref().unwrap_or(""),
                    child.subagent_role,
                    child.is_design_member(),
                );
                entry.1 |= child_role.is_reviewer;
            },
            |_| {},
        );
    }

    let mut effective_snaps: Vec<TaskSnapshot> = Vec::with_capacity(ctx.tasks.len());
    let mut projected_tasks: Vec<ProjectedTaskBoardFacts> = Vec::with_capacity(ctx.tasks.len());
    let mut lane_counts = ProjectedBoardLaneCounts::default();
    let mut center_counts = ProjectedCenterBoardCounts::default();
    let mut in_flight_task_ids: HashSet<String> = HashSet::new();

    for raw in &ctx.tasks {
        let mut eff_snap = raw.clone();
        let eff = resolve_effective_task_status(
            raw.status,
            active_set.contains(&raw.task_id),
            queued_set.contains(&raw.task_id),
        );
        eff_snap.status = eff;

        let is_in_flight = logic::and3(
            !eff_snap.archived,
            cmp::ne(eff_snap.stage, Some(TaskStage::Closed)),
            eff.is_in_flight(),
        );
        mux::mux2_lazy(
            is_in_flight,
            (),
            |_| {
                in_flight_task_ids.insert(eff_snap.task_id.clone());
            },
            |_| {},
        );

        let is_active = eff == TaskStatus::Running;
        let is_queued = eff == TaskStatus::Queued;
        let managed_exec_count = ctx
            .pending_managed_exec_task_counts
            .get(&eff_snap.task_id)
            .copied()
            .unwrap_or(0);
        let waiting_on_timer =
            logic::and(logic::not(is_active), timer_set.contains(&eff_snap.task_id));
        let waiting_on_managed_exec =
            logic::and(logic::not(is_active), cmp::gt(managed_exec_count, 0));
        let is_hold_state = logic::or(
            shared_task_lifecycle_flags(eff).is_waiting_or_paused,
            cmp::eq(eff, TaskStatus::ReadyForReview),
        );
        let runtime_status = project_task_runtime_status(
            is_active,
            waiting_on_timer || waiting_on_managed_exec,
            is_queued,
            is_hold_state,
        )?;

        let (has_live_child, has_live_reviewer) = live_children_flags
            .get(eff_snap.task_id.as_str())
            .copied()
            .unwrap_or((false, false));
        let has_live_delegated_peer = logic::not(
            crate::subjects::s5_terminal_review_plan::collect_live_delegated_peer_ids_pure(
                &tasks_arc_map,
                &active_set,
                &queued_deque,
                &eff_snap,
                crate::shared_chips::shared_main_session_classifier(&eff_snap),
            )
            .is_empty(),
        );

        let semantic_stage = crate::subjects::s11_runtime_projection_plan::resolve_projected_task_wait_context(
            &eff_snap,
            crate::subjects::s11_runtime_projection_plan::ProjectedWaitInputs {
                waiting_on_timer,
                pending_managed_exec_count: mux::mux2(is_active, 0, managed_exec_count),
                has_live_subtasks: has_live_child,
                has_live_reviewer,
                has_live_delegated_peer,
                ..Default::default()
            },
        )
        .semantic_stage;

        let board_lane_raw = classify_board_lane(&eff_snap);
        let board_lane = map_board_lane(board_lane_raw);
        mux::mux2_lazy(
            cmp::eq(board_lane, ProjectedBoardLaneKind::Running),
            (),
            |_| lane_counts.running += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(board_lane, ProjectedBoardLaneKind::Waiting),
            (),
            |_| lane_counts.waiting += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(board_lane, ProjectedBoardLaneKind::ReadyForReview),
            (),
            |_| lane_counts.ready_for_review += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(board_lane, ProjectedBoardLaneKind::Completed),
            (),
            |_| lane_counts.completed += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(board_lane, ProjectedBoardLaneKind::Archived),
            (),
            |_| lane_counts.archived += 1,
            |_| {},
        );

        let is_closed = eff_snap.stage == Some(TaskStage::Closed);
        let awaits_review = task_awaits_review(&eff_snap, has_live_reviewer);
        let center_col_raw = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
            is_closed,
            status: eff,
            awaits_review,
        })?;
        let center_column = map_center_column(center_col_raw);
        let counted_in_center = logic::and4(
            !eff_snap.archived,
            !eff_snap.is_design_member(),
            !eff_snap.is_memory_background(),
            !eff_snap.is_system_wakeup_or_diagnostic(),
        );
        mux::mux2_lazy(
            counted_in_center,
            (),
            |_| {
                mux::mux2_lazy(
                    cmp::eq(center_column, ProjectedCenterColumnKind::Pending),
                    (),
                    |_| center_counts.pending += 1,
                    |_| {},
                );
                mux::mux2_lazy(
                    cmp::eq(center_column, ProjectedCenterColumnKind::InProgress),
                    (),
                    |_| center_counts.in_progress += 1,
                    |_| {},
                );
                mux::mux2_lazy(
                    cmp::eq(center_column, ProjectedCenterColumnKind::PendingReview),
                    (),
                    |_| center_counts.pending_review += 1,
                    |_| {},
                );
                mux::mux2_lazy(
                    cmp::eq(center_column, ProjectedCenterColumnKind::Done),
                    (),
                    |_| center_counts.done += 1,
                    |_| {},
                );
            },
            |_| {},
        );

        let has_ever_run = task_has_ever_run(&eff_snap);
        let is_live = is_execution_active_task_status(eff);
        let is_attention = is_attention_task_status(eff);

        projected_tasks.push(ProjectedTaskBoardFacts {
            task_id: eff_snap.task_id.clone(),
            effective_status: eff,
            runtime_status,
            semantic_stage,
            waiting_on_timer,
            board_lane,
            center_column,
            awaits_review,
            has_ever_run,
            is_live,
            is_in_flight,
            is_attention,
        });
        effective_snaps.push(eff_snap);
    }

    let non_terminal_snaps: Vec<TaskSnapshot> = effective_snaps
        .into_iter()
        .filter(|s| !s.archived && !shared_task_lifecycle_flags(s.status).is_terminal)
        .collect();
    let (auth_ver, mut global, mut projects, mut agents) =
        project_authoritative_status_snapshot_with_active(
            &non_terminal_snaps,
            &known_projects,
            &known_agents,
            &active_set,
            ctx.tasks_version,
        )
        .into_parts();
    for intake in &ctx.active_intakes {
        global.live_count += 1;
        let p = projects.entry(intake.project_id.clone()).or_default();
        p.reasoning_tasks.push(ReasoningTarget {
            agent_key: intake.agent_key.clone(),
            task_id: None,
            title: None,
            subagent_role: None,
        });
        p.live_count += 1;
        p.is_busy = true;
        let a = agents.entry(intake.agent_key.clone()).or_default();
        a.live_count += 1;
        a.reasoning_count += 1;
        a.runtime_status = "busy".to_string();
    }
    global.active_project_count = projects.values().filter(|p| p.live_count > 0).count();
    let global_live_count = global.live_count;
    let global_waiting_count = global.waiting_count;
    let active_project_count = global.active_project_count;
    let auth_status = AuthoritativeStatusProjection::mint(
        __mint_seal(),
        auth_ver,
        global,
        projects,
        agents,
    );

    let has_needs_attention = ctx.design_paused_count > 0
        || projected_tasks.iter().any(|t| t.is_attention);
    let goal_stage = evaluate_project_goal_stage(ProjectGoalStageFacts {
        has_needs_attention,
        has_in_progress: center_counts.in_progress > 0,
        has_pending_review: center_counts.pending_review > 0,
        has_waiting: center_counts.pending > 0,
        has_done: center_counts.done > 0,
    })?
    .to_string();

    let in_flight_ticket_ids: Vec<String> = ctx
        .tickets
        .iter()
        .filter(|t| {
            !t.status.is_terminal()
                && t.linked_task_id
                    .as_deref()
                    .is_some_and(|tid| in_flight_task_ids.contains(tid))
        })
        .map(|t| t.ticket_id.clone())
        .collect();

    Ok(AdmittedBoardProjection::mint(
        __mint_seal(),
        AdmittedBoardProjectionInput {
            mode: validated.mode,
            scope: validated.scope,
            scoped_project: validated.scoped_project,
            can_query_foreign_project_scope: validated.can_query_foreign_project_scope,
            can_see_foreign_projects: validated.can_see_foreign_projects,
            section: validated.section,
            need_overview: validated.need_overview,
            need_board: validated.need_board,
            need_members: validated.need_members,
            need_graph: validated.need_graph,
            root_task_id: validated.root_task_id,
            viewer_agent_key: validated.viewer_agent_key,
            boot_check: validated.boot_check,
            include_tickets: validated.include_tickets,
            tasks_version: ctx.tasks_version,
            history_limit: validated.history_limit,
            history_offset: validated.history_offset,
            done_limit: validated.done_limit,
            done_offset: validated.done_offset,
            deliverables_limit: validated.deliverables_limit,
            goal_stage,
            global_live_count,
            global_waiting_count,
            active_project_count,
            authoritative_status: auth_status,
            lane_counts,
            center_counts,
            in_flight_ticket_ids,
            projected_tasks,
        },
    ))
}

pub const CHIP_CHAIN_S11_BOARD_PROJECTION: ChipChainSpec<2> = ChipChainSpec::new(
    "S11BoardProjection",
    "board_projection_request",
    "admitted_board_projection",
    [
        ChipStepSpec::new("L0ScopeGuard", "board_projection_request", "validated_board_projection_scope", Effect::Pure),
        ChipStepSpec::new("EvaluateBoardProjection", "validated_board_projection_scope", "admitted_board_projection", Effect::Pure),
    ],
);

/// Single authoritative S11 read-model board projection chip (`S11BoardProjection`).

pub fn s11_board_projection(
) -> impl CompositeChip<BoardProjectionContext, BoardProjectionRequest, AdmittedBoardProjection> {
    Chain2::new(
        &CHIP_CHAIN_S11_BOARD_PROJECTION,
        validate_board_projection_scope,
        evaluate_board_projection,
    )
}

// ---------------------------------------------------------------------------
// 2. S11BugViewProjectionChip:
//    ValidateBugViewInputs -> EvaluateBugViewProjection -> AdmittedBugViewProjection
// ---------------------------------------------------------------------------

// @table:decisions module=s11_projection object=BugOpWire
const BUG_OP_WIRE_TABLE: &[(BugOp, &'static str)] = &[
    (BugOp::DispatchTicket, "dispatch_ticket"),
    (BugOp::StartProgress, "start_progress"),
    (BugOp::Resolve, "resolve"),
    (BugOp::Close, "close"),
    (BugOp::Reopen, "reopen"),
    (BugOp::Audit, "audit"),
];

fn bug_op_wire_name(op: BugOp) -> &'static str {
    appsdk_table_engine::find_rule(BUG_OP_WIRE_TABLE, |r| r.0 == op)
        .expect("unambiguous BugOp wire")
        .map(|r| r.1)
        .expect("all BugOp variants registered")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BugViewFilterPolicyRow {
    has_query: bool,
    include_closed: bool,
    apply_search_scoring: bool,
    retain_closed: bool,
}

// @table:decisions module=s11_projection object=BugViewFilterPolicy
const BUG_VIEW_FILTER_POLICY_TABLE: &[BugViewFilterPolicyRow] = &[
    BugViewFilterPolicyRow {
        has_query: false,
        include_closed: false,
        apply_search_scoring: false,
        retain_closed: false,
    },
    BugViewFilterPolicyRow {
        has_query: false,
        include_closed: true,
        apply_search_scoring: false,
        retain_closed: true,
    },
    BugViewFilterPolicyRow {
        has_query: true,
        include_closed: false,
        apply_search_scoring: true,
        retain_closed: false,
    },
    BugViewFilterPolicyRow {
        has_query: true,
        include_closed: true,
        apply_search_scoring: true,
        retain_closed: true,
    },
];

/// Step 1 (`s11_bug_view_projection`): validates project filter, normalizes query, and bounds pagination.
/// Persisted `BugStatus` on every input `BugRecord` is preserved untouched.
fn validate_bug_view_projection_scope<'a>(
    _ctx: &BugViewProjectionContext,
    req: BugViewProjectionRequest<'a>,
) -> Result<ValidatedBugViewInputs, String> {
    let project = ProjectScopeId::parse_optional(req.project_id);
    let query = req.query.trim().to_string();
    let status_group = req
        .status_group
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let limit = req.limit.map(|n| (n as usize).min(500));

    Ok(ValidatedBugViewInputs::mint(
        __mint_seal(),
        ValidatedBugViewInput {
            project,
            kind_filter: req.kind_filter,
            include_closed: req.include_closed,
            status_group,
            query,
            limit,
            offset: req.offset as usize,
        },
    ))
}

/// Step 2 (`s11_bug_view_projection`): filters/ranks bugs, derives `BugFSM` capabilities,
/// aggregates status counts, and evaluates per-project dispatch gates via `BUG_DISPATCH_GATE_TABLE`.
fn evaluate_bug_view_projection(
    ctx: &BugViewProjectionContext,
    validated: ValidatedBugViewInputs,
) -> Result<AdmittedBugViewProjection, String> {
    let validated = validated.into_parts();
    let has_query = !validated.query.is_empty();
    let policy = appsdk_table_engine::find_rule(BUG_VIEW_FILTER_POLICY_TABLE, |r| {
        r.has_query == has_query && r.include_closed == validated.include_closed
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "BUG_VIEW_FILTER_POLICY_TABLE missing rule".to_string())?;

    let mut filtered: Vec<BugRecord> = ctx
        .bugs
        .iter()
        .filter(|b| {
            validated
                .project
                .as_ref()
                .map(|p| b.project_id == p.as_str())
                .unwrap_or(true)
        })
        .filter(|b| {
            validated
                .kind_filter
                .as_ref()
                .map(|k| &b.kind == k)
                .unwrap_or(true)
        })
        .filter(|b| policy.retain_closed || !b.status.is_closed_like())
        .filter(|b| {
            let group = validated.status_group.as_deref();
            let wants_open = logic::or(
                cmp::eq(group, Some("active")),
                cmp::eq(group, Some("open")),
            );
            let wants_closed = cmp::eq(group, Some("closed"));
            mux::mux2(
                wants_open,
                !b.status.is_closed_like(),
                mux::mux2(wants_closed, b.status.is_closed_like(), true),
            )
        })
        .cloned()
        .collect();

    filtered.sort_by(|a, b| {
        bug_severity_rank(a.severity.as_deref(), &a.title)
            .cmp(&bug_severity_rank(b.severity.as_deref(), &b.title))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.bug_id.cmp(&b.bug_id))
    });

    let matched = mux::mux2_lazy(
        policy.apply_search_scoring,
        filtered,
        |bugs| search_bugs_scored(bugs, &validated.query),
        |bugs| bugs,
    );

    let mut counts = ProjectedBugViewCounts {
        total: matched.len(),
        ..Default::default()
    };
    for b in &matched {
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::Open),
            (),
            |_| counts.open += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::InProgress),
            (),
            |_| counts.in_progress += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::Reopened),
            (),
            |_| counts.reopened += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::Resolved),
            (),
            |_| counts.resolved += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::Closed),
            (),
            |_| counts.closed += 1,
            |_| {},
        );
        mux::mux2_lazy(
            cmp::eq(b.status, BugStatus::Unknown),
            (),
            |_| counts.unknown += 1,
            |_| {},
        );
    }

    let total_matched = matched.len();
    let page_iter = matched.into_iter().skip(validated.offset);
    let page: Vec<BugRecord> = page_iter
        .take(validated.limit.unwrap_or(usize::MAX))
        .collect();
    let has_more = validated.offset.saturating_add(page.len()) < total_matched;

    let items: Vec<ProjectedBugViewItem> = page
        .into_iter()
        .map(|bug| {
            let normalized_severity = normalize_bug_severity(bug.severity.as_deref(), &bug.title);
            let severity_rank = bug_severity_rank(bug.severity.as_deref(), &bug.title);
            let ops = enabled_bug_operations(&bug)
                .into_iter()
                .map(|entry| ProjectedBugOpCapability {
                    op: bug_op_wire_name(entry.op),
                    enabled: entry.enabled,
                    reason: entry.reason,
                })
                .collect();
            let status = bug.status;
            ProjectedBugViewItem {
                bug,
                normalized_severity,
                severity_rank,
                can_dispatch_ticket: is_bug_op_enabled(status, BugOp::DispatchTicket),
                can_start_progress: is_bug_op_enabled(status, BugOp::StartProgress),
                can_resolve: is_bug_op_enabled(status, BugOp::Resolve),
                can_close: is_bug_op_enabled(status, BugOp::Close),
                can_reopen: is_bug_op_enabled(status, BugOp::Reopen),
                operations: ops,
            }
        })
        .collect();

    let dispatch_gates: Vec<ProjectedBugDispatchGateStatus> = ctx
        .project_gates
        .iter()
        .map(|g| {
            let (phase, label) = evaluate_bug_dispatch_gate(&BugDispatchGateFacts {
                enabled: g.enabled,
                in_progress: g.in_progress,
                open_count: g.open_count,
                pending_triage: g.pending_triage,
                effective_target: g.effective_target,
                cooldown_remaining_secs: g.cooldown_remaining_secs,
            });
            ProjectedBugDispatchGateStatus {
                project_id: g.project_id.clone(),
                phase: phase.as_str().to_string(),
                label,
                enabled: g.enabled,
                in_progress: g.in_progress,
                open_count: g.open_count,
                pending_triage: g.pending_triage,
                effective_target: g.effective_target,
                cooldown_remaining_secs: g.cooldown_remaining_secs,
            }
        })
        .collect();

    Ok(AdmittedBugViewProjection::mint(
        __mint_seal(),
        AdmittedBugViewProjectionInput {
            project: validated.project,
            kind_filter: validated.kind_filter,
            include_closed: validated.include_closed,
            query: validated.query,
            total_matched,
            has_more,
            counts,
            items,
            dispatch_gates,
        },
    ))
}

pub const CHIP_CHAIN_S11_BUG_VIEW_PROJECTION: ChipChainSpec<2> = ChipChainSpec::new(
    "S11BugViewProjection",
    "bug_view_projection_request",
    "admitted_bug_view_projection",
    [
        ChipStepSpec::new("L0ScopeGuard", "bug_view_projection_request", "validated_bug_view_inputs", Effect::Pure),
        ChipStepSpec::new("EvaluateBugViewProjection", "validated_bug_view_inputs", "admitted_bug_view_projection", Effect::Pure),
    ],
);

/// Single authoritative S11 Bug/Feature view projection chip (`S11BugViewProjection`).

pub fn s11_bug_view_projection<'a>(
) -> impl CompositeChip<BugViewProjectionContext, BugViewProjectionRequest<'a>, AdmittedBugViewProjection> {
    Chain2::new(
        &CHIP_CHAIN_S11_BUG_VIEW_PROJECTION,
        validate_bug_view_projection_scope,
        evaluate_bug_view_projection,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedDeadUpstreamAudits {
    pub project_id: String,
    pub dead_node_ids: Vec<String>,
    pub ranked_audit_ids: Vec<(String, Vec<String>)>,
}

fn project_dead_upstream_audit_selection(
    ctx: &DeadUpstreamAuditProjectionContext<'_>,
    req: DeadUpstreamAuditProjectionRequest,
) -> Result<SelectedDeadUpstreamAudits, String> {
    let pid = canonical_project_id(&req.project_id).trim().to_string();
    let empty_pid = cmp::eq(pid.as_str(), "");
    mux::mux2_lazy(
        empty_pid,
        (),
        |_| -> Result<(), String> { Err("projectId must not be empty".into()) },
        |_| -> Result<(), String> { Ok(()) },
    )?;
    let dead_set: HashSet<&str> = req.dead_node_ids.iter().map(String::as_str).collect();
    let candidates: Vec<(&TaskSnapshot, Vec<String>)> = ctx
        .tasks
        .values()
        .filter_map(|s| {
            let dp = s.dispatch_purpose.as_ref()?;
            (dp.kind == DispatchPurposeKind::DeadUpstreamAudit
                && dp.target_id.as_deref() == Some(pid.as_str())
                && !dp.scope_ids.is_empty())
            .then(|| (s.as_ref(), dp.scope_ids.clone()))
        })
        .collect();
    let order = fold::filter_rank_indices(
        &candidates,
        |(s, _)| {
            !s.archived
                && !s.is_design_member()
                && !s.is_memory_background()
                && !s.is_system_wakeup_or_diagnostic()
                && shared_task_in_project_scope(s, &pid)
        },
        |(s, cov)| {
            let is_live = s.stage != Some(TaskStage::Closed)
                && !shared_task_lifecycle_flags(s.status).is_terminal;
            let overlaps_dead = cov.iter().any(|id| dead_set.contains(id.as_str()));
            (!is_live, !overlaps_dead, std::cmp::Reverse(s.updated_at.clone()))
        },
    );
    let ranked: Vec<(&TaskSnapshot, Vec<String>)> = order
        .into_iter()
        .map(|i| candidates[i].clone())
        .collect();

    Ok(SelectedDeadUpstreamAudits {
        project_id: pid,
        dead_node_ids: req.dead_node_ids,
        ranked_audit_ids: ranked
            .into_iter()
            .map(|(s, cov)| (s.task_id.clone(), cov))
            .collect(),
    })
}

fn project_dead_upstream_audit_phases(
    ctx: &DeadUpstreamAuditProjectionContext<'_>,
    sel: SelectedDeadUpstreamAudits,
) -> Result<DeadUpstreamGraphAuditView, String> {
    let project_audit = sel
        .ranked_audit_ids
        .first()
        .map(|(audit_id, covered)| -> Result<_, String> {
            let audit_snap = ctx
                .tasks
                .get(audit_id)
                .ok_or_else(|| format!("selected audit task disappeared: {audit_id}"))?;
            let cleanup_snap = find_cleanup_task_for_dead_audit(ctx.tasks, audit_id);
            project_dead_upstream_audit_entry(
                audit_snap,
                cleanup_snap,
                ctx.active_ids,
                covered,
            )
        })
        .transpose()?;

    let mut node_audits = BTreeMap::new();
    for dead_tid in sel.dead_node_ids {
        let Some((audit_id, covered)) = sel
            .ranked_audit_ids
            .iter()
            .find(|(_, cov)| cov.iter().any(|id| id == &dead_tid))
        else {
            continue;
        };
        let Some(audit_snap) = ctx.tasks.get(audit_id) else {
            continue;
        };
        let cleanup_snap = find_cleanup_task_for_dead_audit(ctx.tasks, audit_id);
        let proj = project_dead_upstream_audit_entry(
            audit_snap,
            cleanup_snap,
            ctx.active_ids,
            covered,
        )?;
        node_audits.insert(dead_tid, proj);
    }

    Ok(DeadUpstreamGraphAuditView {
        project_audit,
        node_audits,
    })
}

pub const CHIP_CHAIN_S11_DEAD_UPSTREAM_AUDIT_PROJECTION: ChipChainSpec<2> = ChipChainSpec::new(
    "S11DeadUpstreamAuditProjection",
    "dead_upstream_audit_projection_request",
    "dead_upstream_graph_audit_view",
    [
        ChipStepSpec::new("L0FilterProjection", "dead_upstream_audit_projection_request", "selected_dead_upstream_audits", Effect::Pure),
        ChipStepSpec::new("ProjectDeadUpstreamAuditPhases", "selected_dead_upstream_audits", "dead_upstream_graph_audit_view", Effect::Pure),
    ],
);

/// Authoritative S11 compile-time-typed Graph dead-upstream audit status chip
/// (`S11_DEAD_UPSTREAM_AUDIT_PROJECTION`).

pub fn s11_dead_upstream_audit_projection<'a>(
) -> impl CompositeChip<DeadUpstreamAuditProjectionContext<'a>, DeadUpstreamAuditProjectionRequest, DeadUpstreamGraphAuditView, > {
    Chain2::new(
        &CHIP_CHAIN_S11_DEAD_UPSTREAM_AUDIT_PROJECTION,
        project_dead_upstream_audit_selection,
        project_dead_upstream_audit_phases,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionChatPersistenceRow {
    pub event_kind: &'static str,
    pub persist_to_chat: bool,
    pub project_to_dynamic_zone: bool,
    pub deliver_to_agent_inbox: bool,
}

// @table:decisions module=s11_projection object=SessionChatPersistence
pub const SESSION_CHAT_PERSISTENCE_TABLE: &[SessionChatPersistenceRow] = &[
    SessionChatPersistenceRow {
        event_kind: "own_reasoning",
        persist_to_chat: true,
        project_to_dynamic_zone: false,
        deliver_to_agent_inbox: false,
    },
    SessionChatPersistenceRow {
        event_kind: "timer_delivery",
        persist_to_chat: true,
        project_to_dynamic_zone: false,
        deliver_to_agent_inbox: false,
    },
    SessionChatPersistenceRow {
        event_kind: "subtask_receipt",
        persist_to_chat: false,
        project_to_dynamic_zone: true,
        deliver_to_agent_inbox: false,
    },
    SessionChatPersistenceRow {
        event_kind: "task_delivery",
        persist_to_chat: false,
        project_to_dynamic_zone: true,
        deliver_to_agent_inbox: true,
    },
    SessionChatPersistenceRow {
        event_kind: "delegated_progress",
        persist_to_chat: false,
        project_to_dynamic_zone: true,
        deliver_to_agent_inbox: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionChatPersistenceDecision {
    pub persist_to_chat: bool,
    pub project_to_dynamic_zone: bool,
    pub deliver_to_agent_inbox: bool,
}

/// Single-pass table-driven S11 Session chat persistence lookup (demoted from duplicate-lookup empty-cold-slot shell).
pub fn evaluate_session_chat_persistence_with_table(
    table: &[SessionChatPersistenceRow],
    event_kind: &str,
) -> Result<SessionChatPersistenceDecision, String> {
    let trimmed = event_kind.trim();
    let row = appsdk_table_engine::find_rule(table, |r| {
        r.event_kind.eq_ignore_ascii_case(trimmed)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| format!("SESSION_CHAT_PERSISTENCE_TABLE missing `{trimmed}`"))?;
    Ok(SessionChatPersistenceDecision {
        persist_to_chat: row.persist_to_chat,
        project_to_dynamic_zone: row.project_to_dynamic_zone,
        deliver_to_agent_inbox: row.deliver_to_agent_inbox,
    })
}

pub fn evaluate_session_chat_persistence(
    event_kind: &str,
) -> Result<SessionChatPersistenceDecision, String> {
    evaluate_session_chat_persistence_with_table(SESSION_CHAT_PERSISTENCE_TABLE, event_kind)
}

