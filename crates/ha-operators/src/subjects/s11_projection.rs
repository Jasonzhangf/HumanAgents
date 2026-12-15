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

use crate::bug_op::{bug_severity_rank, normalize_bug_severity, search_bugs_scored};
use crate::fsm::{
    classify_board_lane, enabled_bug_operations, evaluate_bug_dispatch_gate, is_bug_op_enabled,
    lookup_scope_visibility, BoardLane, BugDispatchGateFacts, BugOp,
};
use crate::project_center_op::{
    evaluate_project_center_board_column, evaluate_project_goal_stage, task_awaits_review,
    task_has_ever_run, ProjectCenterBoardColumn, ProjectCenterBoardColumnFacts,
    ProjectGoalStageFacts,
};
use crate::status_projection_op::{
    is_attention_task_status, is_live_task_status, project_authoritative_status_snapshot_with_active,
    resolve_effective_task_status, resolve_task_semantic_stage, resolve_waiting_semantic_stage,
    WaitingSemanticFacts,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    default_explicit_agent_for_project, is_global_project, project_id_from_agent_key,
    AdmittedBoardProjection, AdmittedBugViewProjection, AgentRuntimeStatus, ApprovalKind,
    BoardProjectionMode, BoardProjectionRequest, BoardScopeRef, BoardSectionFilter, BugRecord,
    BugStatus, BugViewProjectionRequest, DeliveryOutcome, ProjectScopeId,
    ProjectedBoardLaneCounts, ProjectedBoardLaneKind, ProjectedBugDispatchGateStatus,
    ProjectedBugOpCapability, ProjectedBugViewCounts, ProjectedBugViewItem,
    ProjectedCenterBoardCounts, ProjectedCenterColumnKind, ProjectedTaskBoardFacts,
    ReasoningTarget, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
    ValidatedBoardProjectionScope, ValidatedBugViewInputs, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoardSectionRoutingRow {
    wire: &'static str,
    section: BoardSectionFilter,
    need_overview: bool,
    need_board: bool,
    need_members: bool,
    need_graph: bool,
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
    match lane {
        BoardLane::Running => ProjectedBoardLaneKind::Running,
        BoardLane::Waiting => ProjectedBoardLaneKind::Waiting,
        BoardLane::ReadyForReview => ProjectedBoardLaneKind::ReadyForReview,
        BoardLane::Completed => ProjectedBoardLaneKind::Completed,
        BoardLane::Archived => ProjectedBoardLaneKind::Archived,
    }
}

fn map_center_column(col: ProjectCenterBoardColumn) -> ProjectedCenterColumnKind {
    match col {
        ProjectCenterBoardColumn::Pending => ProjectedCenterColumnKind::Pending,
        ProjectCenterBoardColumn::InProgress => ProjectedCenterColumnKind::InProgress,
        ProjectCenterBoardColumn::PendingReview => ProjectedCenterColumnKind::PendingReview,
        ProjectCenterBoardColumn::Done => ProjectedCenterColumnKind::Done,
    }
}

fn resolve_section_routing(raw: Option<&str>) -> Result<BoardSectionRoutingRow, String> {
    let key = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "overview" => "overview",
            "board" => "board",
            "members" => "members",
            "graph" => "graph",
            _ => "all",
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
    _: &(),
    req: BoardProjectionRequest,
) -> Result<ValidatedBoardProjectionScope, String> {
    let requested_project = ProjectScopeId::parse_optional(req.project_id.as_deref());
    let caller_raw = match req.mode {
        BoardProjectionMode::AuthoritativeStatus | BoardProjectionMode::ProjectCenter => {
            let trimmed = req.caller_agent_key.trim();
            if trimmed.is_empty() {
                if let Some(ref pid) = requested_project {
                    if is_global_project(pid.as_str()) {
                        DEFAULT_CEO_AGENT_KEY.to_string()
                    } else {
                        default_explicit_agent_for_project(pid.as_str())
                    }
                } else {
                    DEFAULT_CEO_AGENT_KEY.to_string()
                }
            } else {
                trimmed.to_string()
            }
        }
        BoardProjectionMode::UnifiedStateSnapshot | BoardProjectionMode::ScopeStatus => {
            req.caller_agent_key.clone()
        }
    };

    let scope = BoardScopeRef::new(&caller_raw, requested_project.clone())?;
    let vis = lookup_scope_visibility(scope.caller_role());
    let caller_proj = project_id_from_agent_key(scope.caller_agent_key());

    let scoped_project = if vis.can_query_foreign_project_scope {
        requested_project.clone()
    } else if !caller_proj.is_empty() {
        Some(ProjectScopeId::parse(caller_proj)?)
    } else {
        requested_project.clone()
    };

    let section_row = resolve_section_routing(req.section.as_deref())?;
    let root_task_id = req
        .root_task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let default_viewer = match scoped_project.as_ref() {
        Some(pid) if !is_global_project(pid.as_str()) => {
            default_explicit_agent_for_project(pid.as_str())
        }
        _ => DEFAULT_CEO_AGENT_KEY.to_string(),
    };
    let viewer_agent_key = req
        .viewer_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_viewer);

    Ok(ValidatedBoardProjectionScope {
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
        tasks_version: req.tasks_version,
        known_project_ids: req.known_project_ids,
        known_agent_keys: req.known_agent_keys,
        active_task_ids: req.active_task_ids,
        queued_task_ids: req.queued_task_ids,
        pending_timer_task_ids: req.pending_timer_task_ids,
        active_intakes: req.active_intakes,
        tasks: req.tasks,
        tickets: req.tickets,
        design_paused_count: req.design_paused_count,
        history_limit: req.history_limit.unwrap_or(12).min(200),
        history_offset: req.history_offset,
        done_limit: req.done_limit.map(|v| v.min(500)).unwrap_or(usize::MAX),
        done_offset: req.done_offset,
        deliverables_limit: req.deliverables_limit.unwrap_or(12).min(100),
    })
}

/// Step 2 (`s11_board_projection`): computes authoritative effective status, semantic stage,
/// board lane, Project Center board column, goal stage, and global live/waiting counts.
fn evaluate_board_projection(
    _: &(),
    validated: ValidatedBoardProjectionScope,
) -> Result<AdmittedBoardProjection, String> {
    let active_set: HashSet<String> = validated.active_task_ids.iter().cloned().collect();
    let queued_set: HashSet<String> = validated.queued_task_ids.iter().cloned().collect();
    let timer_set: HashSet<String> = validated.pending_timer_task_ids.iter().cloned().collect();
    let known_projects: HashSet<String> = validated.known_project_ids.iter().cloned().collect();
    let known_agents: HashSet<String> = validated.known_agent_keys.iter().cloned().collect();

    // Precompute live child / reviewer flags per parent using effective task statuses.
    let mut live_children_flags: HashMap<&str, (bool, bool)> = HashMap::new();
    for child in &validated.tasks {
        if child.archived {
            continue;
        }
        let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let eff = resolve_effective_task_status(
            child.status,
            active_set.contains(&child.task_id),
            queued_set.contains(&child.task_id),
        );
        if matches!(
            eff,
            TaskStatus::Created
                | TaskStatus::Queued
                | TaskStatus::Running
                | TaskStatus::Waiting
                | TaskStatus::Blocked
        ) {
            let entry = live_children_flags.entry(pid).or_insert((false, false));
            entry.0 = true;
            entry.1 |= child.subagent_role == Some(SubagentRole::Reviewer);
        }
    }

    let mut effective_snaps: Vec<TaskSnapshot> = Vec::with_capacity(validated.tasks.len());
    let mut projected_tasks: Vec<ProjectedTaskBoardFacts> =
        Vec::with_capacity(validated.tasks.len());
    let mut lane_counts = ProjectedBoardLaneCounts::default();
    let mut center_counts = ProjectedCenterBoardCounts::default();
    let mut in_flight_task_ids: HashSet<String> = HashSet::new();

    for raw in &validated.tasks {
        let mut eff_snap = raw.clone();
        let eff = resolve_effective_task_status(
            raw.status,
            active_set.contains(&raw.task_id),
            queued_set.contains(&raw.task_id),
        );
        eff_snap.status = eff;

        let is_in_flight =
            !eff_snap.archived && eff_snap.stage != Some(TaskStage::Closed) && eff.is_in_flight();
        if is_in_flight {
            in_flight_task_ids.insert(eff_snap.task_id.clone());
        }

        let is_active = eff == TaskStatus::Running;
        let is_queued = eff == TaskStatus::Queued;
        let waiting_on_timer = !is_active && timer_set.contains(&eff_snap.task_id);
        let is_hold_state = matches!(
            eff,
            TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
        );
        let runtime_status = appsdk_table_engine::find_rule(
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
        .ok_or_else(|| "TASK_RUNTIME_STATUS_PROJECTION_TABLE missing rule".to_string())?;

        let (has_live_child, has_live_reviewer) = live_children_flags
            .get(eff_snap.task_id.as_str())
            .copied()
            .unwrap_or((false, false));

        let waiting_facts = WaitingSemanticFacts {
            status: Some(eff),
            has_live_reviewer,
            has_live_child,
            has_user_question: eff_snap.pending_ask.is_some(),
            has_human_permission_request: eff_snap.pending_approval.as_ref().is_some_and(|a| {
                a.kind == ApprovalKind::Permission
                    && a.requires_human
                    && a.current_approver == "human"
            }),
            awaits_manager_acceptance: eff_snap.requires_manager_acceptance,
            awaits_review: eff_snap.delivery_outcome == Some(DeliveryOutcome::ExecutedPendingReview)
                || eff_snap.stage == Some(TaskStage::ReadyForReview),
        };
        let semantic_stage = if waiting_on_timer {
            "等待定时唤醒".to_string()
        } else if let Some(stage) = resolve_waiting_semantic_stage(waiting_facts) {
            stage.to_string()
        } else {
            resolve_task_semantic_stage(eff, eff_snap.stage).to_string()
        };

        let board_lane_raw = classify_board_lane(&eff_snap);
        let board_lane = map_board_lane(board_lane_raw);
        match board_lane {
            ProjectedBoardLaneKind::Running => lane_counts.running += 1,
            ProjectedBoardLaneKind::Waiting => lane_counts.waiting += 1,
            ProjectedBoardLaneKind::ReadyForReview => lane_counts.ready_for_review += 1,
            ProjectedBoardLaneKind::Completed => lane_counts.completed += 1,
            ProjectedBoardLaneKind::Archived => lane_counts.archived += 1,
        }

        let is_closed = eff_snap.stage == Some(TaskStage::Closed);
        let awaits_review = task_awaits_review(&eff_snap, has_live_reviewer);
        let center_col_raw = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
            is_closed,
            status: eff,
            awaits_review,
        })?;
        let center_column = map_center_column(center_col_raw);
        if !eff_snap.archived
            && !eff_snap.is_design_member()
            && !eff_snap.is_memory_background()
            && !eff_snap.is_system_wakeup_or_diagnostic()
        {
            match center_column {
                ProjectedCenterColumnKind::Pending => center_counts.pending += 1,
                ProjectedCenterColumnKind::InProgress => center_counts.in_progress += 1,
                ProjectedCenterColumnKind::PendingReview => center_counts.pending_review += 1,
                ProjectedCenterColumnKind::Done => center_counts.done += 1,
            }
        }

        let has_ever_run = task_has_ever_run(&eff_snap);
        let is_live = is_live_task_status(eff);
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
        .filter(|s| !s.archived && !s.status.is_terminal())
        .collect();
    let mut auth_status = project_authoritative_status_snapshot_with_active(
        &non_terminal_snaps,
        &known_projects,
        &known_agents,
        &active_set,
        validated.tasks_version,
    );
    for intake in &validated.active_intakes {
        auth_status.global.live_count += 1;
        let p = auth_status
            .projects
            .entry(intake.project_id.clone())
            .or_default();
        p.reasoning_tasks.push(ReasoningTarget {
            agent_key: intake.agent_key.clone(),
            task_id: None,
            title: None,
            subagent_role: None,
        });
        p.live_count += 1;
        p.is_busy = true;
        let a = auth_status
            .agents
            .entry(intake.agent_key.clone())
            .or_default();
        a.live_count += 1;
        a.reasoning_count += 1;
        a.runtime_status = "busy".to_string();
    }
    auth_status.global.active_project_count = auth_status
        .projects
        .values()
        .filter(|p| p.live_count > 0)
        .count();

    let has_needs_attention = validated.design_paused_count > 0
        || projected_tasks.iter().any(|t| t.is_attention);
    let goal_stage = evaluate_project_goal_stage(ProjectGoalStageFacts {
        has_needs_attention,
        has_in_progress: center_counts.in_progress > 0,
        has_pending_review: center_counts.pending_review > 0,
        has_waiting: center_counts.pending > 0,
        has_done: center_counts.done > 0,
    })?
    .to_string();

    let in_flight_ticket_ids: Vec<String> = validated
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

    Ok(AdmittedBoardProjection {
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
        tasks_version: validated.tasks_version,
        history_limit: validated.history_limit,
        history_offset: validated.history_offset,
        done_limit: validated.done_limit,
        done_offset: validated.done_offset,
        deliverables_limit: validated.deliverables_limit,
        goal_stage,
        global_live_count: auth_status.global.live_count,
        global_waiting_count: auth_status.global.waiting_count,
        active_project_count: auth_status.global.active_project_count,
        authoritative_status: auth_status,
        lane_counts,
        center_counts,
        in_flight_ticket_ids,
        projected_tasks,
    })
}

/// Single authoritative S11 read-model board projection chip (`S11BoardProjection`).
#[compile_chips(typed)]
pub fn s11_board_projection(
) -> impl CompositeChip<(), BoardProjectionRequest, AdmittedBoardProjection> {
    StaticChain::bind_chips(
        "S11BoardProjection",
        "board_projection_request",
        "admitted_board_projection",
        [
            Chip::new(
                "ValidateBoardProjectionScope",
                "board_projection_request",
                "validated_board_projection_scope",
                Effect::Pure,
                validate_board_projection_scope,
            ),
            Chip::new(
                "EvaluateBoardProjection",
                "validated_board_projection_scope",
                "admitted_board_projection",
                Effect::Pure,
                evaluate_board_projection,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S11BugViewProjectionChip:
//    ValidateBugViewInputs -> EvaluateBugViewProjection -> AdmittedBugViewProjection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BugOpWireRow {
    op: BugOp,
    wire: &'static str,
}

// @table:decisions module=s11_projection object=BugOpWire
const BUG_OP_WIRE_TABLE: &[BugOpWireRow] = &[
    BugOpWireRow {
        op: BugOp::DispatchTicket,
        wire: "dispatch_ticket",
    },
    BugOpWireRow {
        op: BugOp::StartProgress,
        wire: "start_progress",
    },
    BugOpWireRow {
        op: BugOp::Resolve,
        wire: "resolve",
    },
    BugOpWireRow {
        op: BugOp::Close,
        wire: "close",
    },
    BugOpWireRow {
        op: BugOp::Reopen,
        wire: "reopen",
    },
    BugOpWireRow {
        op: BugOp::Audit,
        wire: "audit",
    },
];

fn bug_op_wire_name(op: BugOp) -> &'static str {
    appsdk_table_engine::find_rule(BUG_OP_WIRE_TABLE, |r| r.op == op)
        .expect("unambiguous BugOp wire")
        .map(|r| r.wire)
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
fn validate_bug_view_inputs(
    _: &(),
    req: BugViewProjectionRequest,
) -> Result<ValidatedBugViewInputs, String> {
    let project = ProjectScopeId::parse_optional(req.project_id.as_deref());
    let query = req.query.trim().to_string();
    let status_group = req
        .status_group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let limit = req.limit.map(|n| n.min(500));

    Ok(ValidatedBugViewInputs {
        project,
        kind_filter: req.kind_filter,
        include_closed: req.include_closed,
        status_group,
        query,
        limit,
        offset: req.offset,
        bugs: req.bugs,
        project_gates: req.project_gates,
    })
}

/// Step 2 (`s11_bug_view_projection`): filters/ranks bugs, derives `BugFSM` capabilities,
/// aggregates status counts, and evaluates per-project dispatch gates via `BUG_DISPATCH_GATE_TABLE`.
fn evaluate_bug_view_projection(
    _: &(),
    validated: ValidatedBugViewInputs,
) -> Result<AdmittedBugViewProjection, String> {
    let has_query = !validated.query.is_empty();
    let policy = appsdk_table_engine::find_rule(BUG_VIEW_FILTER_POLICY_TABLE, |r| {
        r.has_query == has_query && r.include_closed == validated.include_closed
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "BUG_VIEW_FILTER_POLICY_TABLE missing rule".to_string())?;

    let mut filtered: Vec<BugRecord> = validated
        .bugs
        .into_iter()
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
        .filter(|b| match validated.status_group.as_deref() {
            Some("active") | Some("open") => !b.status.is_closed_like(),
            Some("closed") => b.status.is_closed_like(),
            _ => true,
        })
        .collect();

    filtered.sort_by(|a, b| {
        bug_severity_rank(a.severity.as_deref(), &a.title)
            .cmp(&bug_severity_rank(b.severity.as_deref(), &b.title))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.bug_id.cmp(&b.bug_id))
    });

    let matched = if policy.apply_search_scoring {
        search_bugs_scored(filtered, &validated.query)
    } else {
        filtered
    };

    let mut counts = ProjectedBugViewCounts {
        total: matched.len(),
        ..Default::default()
    };
    for b in &matched {
        match b.status {
            BugStatus::Open => counts.open += 1,
            BugStatus::InProgress => counts.in_progress += 1,
            BugStatus::Reopened => counts.reopened += 1,
            BugStatus::Resolved => counts.resolved += 1,
            BugStatus::Closed => counts.closed += 1,
            BugStatus::Unknown => counts.unknown += 1,
        }
    }

    let total_matched = matched.len();
    let page_iter = matched.into_iter().skip(validated.offset);
    let page: Vec<BugRecord> = match validated.limit {
        Some(lim) => page_iter.take(lim).collect(),
        None => page_iter.collect(),
    };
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

    let dispatch_gates: Vec<ProjectedBugDispatchGateStatus> = validated
        .project_gates
        .into_iter()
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
                project_id: g.project_id,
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

    Ok(AdmittedBugViewProjection {
        project: validated.project,
        kind_filter: validated.kind_filter,
        include_closed: validated.include_closed,
        query: validated.query,
        total_matched,
        has_more,
        counts,
        items,
        dispatch_gates,
    })
}

/// Single authoritative S11 Bug/Feature view projection chip (`S11BugViewProjection`).
#[compile_chips(typed)]
pub fn s11_bug_view_projection(
) -> impl CompositeChip<(), BugViewProjectionRequest, AdmittedBugViewProjection> {
    StaticChain::bind_chips(
        "S11BugViewProjection",
        "bug_view_projection_request",
        "admitted_bug_view_projection",
        [
            Chip::new(
                "ValidateBugViewInputs",
                "bug_view_projection_request",
                "validated_bug_view_inputs",
                Effect::Pure,
                validate_bug_view_inputs,
            ),
            Chip::new(
                "EvaluateBugViewProjection",
                "validated_bug_view_inputs",
                "admitted_bug_view_projection",
                Effect::Pure,
                evaluate_bug_view_projection,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{BugKind, BugProjectDispatchGateInput, TicketRecord, TicketStatus};
    use pipeline_runtime::ontology::CompositeChip;

    fn mk_task(id: &str, project_id: &str, status: TaskStatus) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "do work",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
        }))
        .expect("valid TaskSnapshot");
        snap.project_id = Some(project_id.to_string());
        snap.agent_key = Some(format!("{project_id}:implicit"));
        snap.status = status;
        snap
    }

    fn mk_bug(id: &str, project_id: &str, status: BugStatus, severity: Option<&str>) -> BugRecord {
        BugRecord {
            bug_id: id.to_string(),
            project_id: project_id.to_string(),
            kind: BugKind::Bug,
            title: format!("Defect {id}"),
            description: "repro steps".to_string(),
            status,
            severity: severity.map(ToString::to_string),
            source: "test".to_string(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: Vec::new(),
            evidence: Vec::new(),
            linked_ticket_ids: Vec::new(),
            resolution: None,
            created_by: "user".to_string(),
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn inspect_and_graph_topology_valid_for_all_s11_chips() {
        let board_insp = s11_board_projection().inspect();
        assert_eq!(
            board_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateBoardProjectionScope", "EvaluateBoardProjection"]
        );
        pipeline_runtime::graph_topology(&board_insp.graph).unwrap();
        assert_eq!(board_insp.graph.id, "S11BoardProjection");

        let bug_insp = s11_bug_view_projection().inspect();
        assert_eq!(
            bug_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateBugViewInputs", "EvaluateBugViewProjection"]
        );
        pipeline_runtime::graph_topology(&bug_insp.graph).unwrap();
        assert_eq!(bug_insp.graph.id, "S11BugViewProjection");
    }

    #[test]
    fn s11_board_projection_enforces_scope_effective_status_and_lanes() {
        let mut active_task = mk_task("t-run", "p-alpha", TaskStatus::Running);
        active_task.stage = Some(TaskStage::Executing);
        // Persisted Running without membership in `active_task_ids` projects to Stopped.
        let stale_running = mk_task("t-stale", "p-alpha", TaskStatus::Running);
        let review_task = mk_task("t-rev", "p-alpha", TaskStatus::ReadyForReview);

        let ticket: TicketRecord = serde_json::from_value(serde_json::json!({
            "ticketId": "TKT-1",
            "projectId": "p-alpha",
            "kind": "engineering",
            "title": "Fix alpha",
            "description": "details",
            "status": "in_progress",
            "assigneeAgentKey": "p-alpha:explicit",
            "fromAgentKey": "global:ceo",
            "linkedTaskId": "t-run",
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(ticket.status, TicketStatus::InProgress);

        // Explicit caller in `p-alpha` cannot hijack foreign project scope `p-other`.
        let out = s11_board_projection()
            .run(
                &(),
                BoardProjectionRequest {
                    mode: BoardProjectionMode::UnifiedStateSnapshot,
                    caller_agent_key: "p-alpha:explicit".to_string(),
                    project_id: Some("p-other".to_string()),
                    root_task_id: None,
                    viewer_agent_key: None,
                    section: Some("board".to_string()),
                    boot_check: false,
                    include_tickets: true,
                    tasks_version: 7,
                    known_project_ids: vec!["p-alpha".to_string()],
                    known_agent_keys: vec![
                        "p-alpha:explicit".to_string(),
                        "p-alpha:implicit".to_string(),
                    ],
                    active_task_ids: vec!["t-run".to_string()],
                    queued_task_ids: Vec::new(),
                    pending_timer_task_ids: Vec::new(),
                    active_intakes: vec![ha_types::ActiveIntakeProjectionInput {
                        project_id: "p-alpha".to_string(),
                        agent_key: "p-alpha:explicit".to_string(),
                    }],
                    tasks: vec![active_task, stale_running, review_task],
                    tickets: vec![ticket],
                    design_paused_count: 0,
                    history_limit: None,
                    history_offset: 0,
                    done_limit: None,
                    done_offset: 0,
                    deliverables_limit: None,
                },
            )
            .expect("valid board projection");

        assert_eq!(
            out.scoped_project.as_ref().map(ProjectScopeId::as_str),
            Some("p-alpha")
        );
        assert!(!out.can_query_foreign_project_scope);
        assert!(out.need_board);
        assert!(!out.need_overview);
        assert_eq!(out.tasks_version, 7);
        assert_eq!(out.lane_counts.running, 1);
        assert_eq!(out.lane_counts.ready_for_review, 1);
        assert_eq!(out.lane_counts.completed, 1);
        assert_eq!(out.in_flight_ticket_ids, vec!["TKT-1".to_string()]);
        assert_eq!(out.global_live_count, 2);
        assert_eq!(out.authoritative_status.global.live_count, 2);
        assert_eq!(
            out.authoritative_status
                .agents
                .get("p-alpha:explicit")
                .map(|a| a.runtime_status.as_str()),
            Some("busy")
        );

        let stale_facts = out
            .projected_tasks
            .iter()
            .find(|t| t.task_id == "t-stale")
            .unwrap();
        assert_eq!(stale_facts.effective_status, TaskStatus::Stopped);
        assert_eq!(stale_facts.runtime_status, AgentRuntimeStatus::Offline);
        assert_eq!(stale_facts.board_lane, ProjectedBoardLaneKind::Completed);

        // Blank caller on non-ProjectCenter mode is rejected fail-closed.
        assert!(s11_board_projection()
            .run(
                &(),
                BoardProjectionRequest {
                    mode: BoardProjectionMode::ScopeStatus,
                    caller_agent_key: "   ".to_string(),
                    project_id: None,
                    root_task_id: None,
                    viewer_agent_key: None,
                    section: None,
                    boot_check: false,
                    include_tickets: false,
                    tasks_version: 1,
                    known_project_ids: Vec::new(),
                    known_agent_keys: Vec::new(),
                    active_task_ids: Vec::new(),
                    queued_task_ids: Vec::new(),
                    pending_timer_task_ids: Vec::new(),
                    active_intakes: Vec::new(),
                    tasks: Vec::new(),
                    tickets: Vec::new(),
                    design_paused_count: 0,
                    history_limit: None,
                    history_offset: 0,
                    done_limit: None,
                    done_offset: 0,
                    deliverables_limit: None,
                },
            )
            .is_err());
    }

    #[test]
    fn s11_bug_view_projection_preserves_persisted_status_and_derives_fsm_ops_and_gates() {
        let open_p1 = mk_bug("BUG-p1-0001", "p1", BugStatus::Open, Some("p1"));
        let in_prog_p0 = mk_bug("BUG-p1-0002", "p1", BugStatus::InProgress, Some("p0"));
        let closed_p2 = mk_bug("BUG-p1-0003", "p1", BugStatus::Closed, Some("p2"));
        let foreign = mk_bug("BUG-p2-0001", "p2", BugStatus::Open, Some("p0"));

        let out = s11_bug_view_projection()
            .run(
                &(),
                BugViewProjectionRequest {
                    project_id: Some(" p1 ".to_string()),
                    kind_filter: Some(BugKind::Bug),
                    include_closed: false,
                    status_group: None,
                    query: String::new(),
                    limit: Some(10),
                    offset: 0,
                    bugs: vec![open_p1, in_prog_p0, closed_p2, foreign],
                    project_gates: vec![BugProjectDispatchGateInput {
                        project_id: "p1".to_string(),
                        enabled: true,
                        in_progress: 1,
                        open_count: 1,
                        pending_triage: 0,
                        effective_target: 4,
                        cooldown_remaining_secs: 0,
                    }],
                },
            )
            .expect("valid bug view projection");

        assert_eq!(out.total_matched, 2);
        assert!(!out.has_more);
        assert_eq!(out.counts.open, 1);
        assert_eq!(out.counts.in_progress, 1);
        assert_eq!(out.counts.closed, 0);
        // Sorted by severity rank: p0 first, then p1.
        assert_eq!(out.items[0].bug.bug_id, "BUG-p1-0002");
        assert_eq!(out.items[0].bug.status, BugStatus::InProgress);
        assert!(!out.items[0].can_start_progress);
        assert!(out.items[0].can_resolve);
        assert_eq!(out.items[1].bug.bug_id, "BUG-p1-0001");
        assert!(out.items[1].can_start_progress);
        assert!(out.items[1].can_dispatch_ticket);
        assert!(!out.items[1].can_reopen);

        assert_eq!(out.dispatch_gates.len(), 1);
        assert_eq!(out.dispatch_gates[0].phase, "ready");

        // Verify `status_group: Some("closed")` filters to closed-like records cleanly.
        let closed_out = s11_bug_view_projection()
            .run(
                &(),
                BugViewProjectionRequest {
                    project_id: Some("p1".to_string()),
                    kind_filter: Some(BugKind::Bug),
                    include_closed: true,
                    status_group: Some("CLOSED".to_string()),
                    query: String::new(),
                    limit: None,
                    offset: 0,
                    bugs: vec![
                        mk_bug("BUG-p1-0001", "p1", BugStatus::Open, Some("p1")),
                        mk_bug("BUG-p1-0003", "p1", BugStatus::Closed, Some("p2")),
                    ],
                    project_gates: Vec::new(),
                },
            )
            .expect("valid closed bug view projection");
        assert_eq!(closed_out.total_matched, 1);
        assert_eq!(closed_out.items[0].bug.bug_id, "BUG-p1-0003");
    }
}
