//! S11 Projection runtime Subject (`S11_PROJECTION`, layer `L3Peripheral` read-model).
//!
//! Orchestrates pure `ha_operators::subjects::s11_projection` chips (`S11_BOARD_PROJECTION`,
//! `S11_BUG_VIEW_PROJECTION`, `S11_PROJECT_OVERVIEW`, `S11_MEMBER_DUAL_STATUS`,
//! `S11_EXECUTION_GRAPH`) and drives read-model views in `projection.rs`,
//! `project_center.rs`, `bugs.rs`, `dispatch/context_memory.rs`, and `ha-server`
//! without mutating durable ledgers.

use crate::{KernelRuntime, ProjectCenterOptions};
use ha_operators::project_center_op::{
    find_cleanup_task_for_dead_audit, project_dead_upstream_audit_entry,
};
use ha_operators::subjects::s11_projection::s11_bug_view_projection;
use ha_types::{
    ActiveIntakeProjectionInput, AdmittedBugViewProjection, BoardProjectionContext,
    BoardProjectionMode, BoardProjectionRequest, BugKind, BugViewProjectionContext,
    BugViewProjectionRequest, DeadUpstreamAuditProjection, DesignSessionStatus, KernelError,
    TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;

/// Captures a consistent read-only runtime snapshot into `(BoardProjectionContext, BoardProjectionRequest)`
/// for `S11_BOARD_PROJECTION`. In `ProjectCenter` mode, scopes task cloning strictly to `project_id`
/// so foreign projects' task tables are never cloned or scanned.
pub fn build_board_projection_inputs(
    rt: &KernelRuntime,
    mode: BoardProjectionMode,
    caller_agent_key: &str,
    project_id: Option<&str>,
    opts: Option<&ProjectCenterOptions<'_>>,
    include_tickets: bool,
    boot_check: bool,
) -> (BoardProjectionContext, BoardProjectionRequest) {
    let tasks_version = rt.tasks_version();
    let (
        known_project_ids,
        known_agent_keys,
        active_task_ids,
        queued_task_ids,
        pending_timer_task_ids,
        active_intakes,
        tasks,
    ) = {
        let st = rt.read_state();
        let mut known_projects = Vec::new();
        let mut known_agents = Vec::new();
        let mut scoped_proj_cwd: Option<String> = None;
        let target_pid = project_id.map(str::trim).filter(|s| !s.is_empty());

        for p in &st.workspaces.global_projects {
            if Some(p.id.as_str()) == target_pid {
                scoped_proj_cwd = Some(p.cwd.clone());
            }
            known_projects.push(p.id.clone());
            for a in &p.agents {
                known_agents.push(a.key.clone());
            }
        }
        for w in &st.workspaces.workspaces {
            for p in &w.projects {
                if Some(p.id.as_str()) == target_pid {
                    let cwd = if p.cwd.trim().is_empty() {
                        w.cwd.clone()
                    } else {
                        p.cwd.clone()
                    };
                    scoped_proj_cwd = Some(cwd);
                }
                known_projects.push(p.id.clone());
                for a in &p.agents {
                    known_agents.push(a.key.clone());
                }
            }
        }

        let active_ids: Vec<String> = st.active.iter().cloned().collect();
        let queued_ids: Vec<String> = st.queue.iter().cloned().collect();
        let timer_ids: Vec<String> = st
            .pending_timers
            .values()
            .filter_map(|t| t.task_id.clone())
            .collect();
        let intakes: Vec<ActiveIntakeProjectionInput> = st
            .active_intakes
            .values()
            .map(|intake| ActiveIntakeProjectionInput {
                project_id: intake.project_id.clone(),
                agent_key: intake.agent_key.clone(),
            })
            .collect();

        let is_global_project_center = mode == BoardProjectionMode::ProjectCenter
            && !boot_check
            && target_pid.is_some_and(ha_types::is_global_project);

        let snaps: Vec<TaskSnapshot> = if mode == BoardProjectionMode::ProjectCenter {
            if is_global_project_center {
                st.tasks.values().cloned().collect()
            } else if let Some(pid) = target_pid {
                let prefix = format!("{pid}:");
                let cwd_opt = scoped_proj_cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                st.tasks
                    .values()
                    .filter(|snap| {
                        KernelRuntime::task_matches_project_in_state(
                            snap,
                            Some(pid),
                            Some(prefix.as_str()),
                            cwd_opt,
                        )
                    })
                    .cloned()
                    .collect()
            } else {
                st.tasks.values().cloned().collect()
            }
        } else {
            st.tasks.values().cloned().collect()
        };

        (
            known_projects,
            known_agents,
            active_ids,
            queued_ids,
            timer_ids,
            intakes,
            snaps,
        )
    };

    let tickets = if include_tickets {
        rt.list_structured_tickets(project_id)
    } else {
        Vec::new()
    };
    let design_paused_count = if mode == BoardProjectionMode::ProjectCenter && !boot_check {
        project_id
            .map(|pid| {
                let filter_pid = (!ha_types::is_global_project(pid)).then_some(pid);
                rt.list_design_sessions(filter_pid)
                    .into_iter()
                    .filter(|d| d.status == DesignSessionStatus::PausedForHuman)
                    .count()
            })
            .unwrap_or(0)
    } else {
        0
    };

    let ctx = BoardProjectionContext {
        tasks_version,
        known_project_ids,
        known_agent_keys,
        active_task_ids,
        queued_task_ids,
        pending_timer_task_ids,
        active_intakes,
        tasks,
        tickets,
        design_paused_count,
        caller_agent_key: caller_agent_key.to_string(),
        project_id: project_id.map(ToString::to_string),
        root_task_id: opts.and_then(|o| o.root_task_id.map(ToString::to_string)),
        viewer_agent_key: opts.and_then(|o| o.viewer_agent_key.map(ToString::to_string)),
        section: opts.and_then(|o| o.section.map(ToString::to_string)),
    };
    let req = BoardProjectionRequest {
        mode,
        boot_check,
        include_tickets,
        history_limit: opts
            .and_then(|o| o.history_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
        history_offset: opts
            .map(|o| o.history_offset.min(u32::MAX as usize) as u32)
            .unwrap_or(0),
        done_limit: opts
            .and_then(|o| o.done_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
        done_offset: opts
            .map(|o| o.done_offset.min(u32::MAX as usize) as u32)
            .unwrap_or(0),
        deliverables_limit: opts
            .and_then(|o| o.deliverables_limit)
            .map(|n| n.min(u32::MAX as usize) as u32),
    };
    (ctx, req)
}

/// Authoritative S11 runtime entrypoint for Bug/Feature view projection (`list_bugs` /
/// `search_bugs`) without mutating persisted `BugStatus`.
#[allow(clippy::too_many_arguments)]
pub fn project_bug_view(
    rt: &KernelRuntime,
    project_id: Option<&str>,
    kind_filter: Option<BugKind>,
    include_closed: bool,
    status_group: Option<&str>,
    query: &str,
    limit: Option<usize>,
    offset: usize,
) -> Result<AdmittedBugViewProjection, KernelError> {
    let ctx = BugViewProjectionContext {
        bugs: rt.list_bugs(None, None, true),
        project_gates: Vec::new(),
    };
    let res = s11_bug_view_projection()
        .run(
            &ctx,
            BugViewProjectionRequest {
                project_id,
                kind_filter,
                include_closed,
                status_group,
                query,
                limit: limit.map(|n| n.min(u32::MAX as usize) as u32),
                offset: offset.min(u32::MAX as usize) as u32,
            },
        )
        .map_err(KernelError::Invalid);
    res
}

/// Projects a single Stage-1 dead-upstream audit task using the shared S11 entry helper.
pub fn project_single_dead_upstream_audit(
    rt: &KernelRuntime,
    audit_snap: &TaskSnapshot,
    covered_task_ids: &[String],
) -> Result<DeadUpstreamAuditProjection, KernelError> {
    let st = rt.read_state();
    let cleanup_snap = find_cleanup_task_for_dead_audit(&st.tasks, &audit_snap.task_id);
    project_dead_upstream_audit_entry(audit_snap, cleanup_snap, &st.active, covered_task_ids)
        .map_err(KernelError::Invalid)
}

