//! S11 Projection runtime Subject (`S11_PROJECTION`, layer `L3Peripheral` read-model).
//!
//! Orchestrates pure `ha_operators::subjects::s11_projection` chips (`S11_BOARD_PROJECTION`,
//! `S11_BUG_VIEW_PROJECTION`) and drives read-model views in `projection.rs`,
//! `project_center.rs`, `bugs.rs`, `dispatch/context_memory.rs`, and `ha-server`
//! without mutating durable ledgers.

use crate::{KernelRuntime, ProjectCenterOptions};
use ha_operators::project_center_op::{
    find_cleanup_task_for_dead_audit, project_dead_upstream_audit_entry,
};
use ha_operators::subjects::s11_projection::{
    s11_board_projection, s11_bug_view_projection, s11_dead_upstream_audit_projection,
};
use ha_types::{
    ActiveIntakeProjectionInput, AdmittedBoardProjection, AdmittedBugViewProjection,
    AuthoritativeStatusProjection, BoardProjectionContext, BoardProjectionMode,
    BoardProjectionRequest, BugKind, BugViewProjectionContext, BugViewProjectionRequest,
    DeadUpstreamAuditProjection, DeadUpstreamAuditProjectionContext,
    DeadUpstreamAuditProjectionRequest, DeadUpstreamGraphAuditView, DesignSessionStatus,
    KernelError, TaskSnapshot,
};
use pipeline_runtime::ontology::CompositeChip;

/// Adjudicates a board/status read-model projection request through `S11_BOARD_PROJECTION`.
pub fn admit_board_projection(
    ctx: &BoardProjectionContext,
    req: BoardProjectionRequest,
) -> Result<AdmittedBoardProjection, KernelError> {
    s11_board_projection()
        .run(ctx, req)
        .map_err(KernelError::Invalid)
}

/// Adjudicates a Bug/Feature view projection request through `S11_BUG_VIEW_PROJECTION`.
pub fn admit_bug_view_projection(
    ctx: &BugViewProjectionContext,
    req: BugViewProjectionRequest,
) -> Result<AdmittedBugViewProjection, KernelError> {
    s11_bug_view_projection()
        .run(ctx, req)
        .map_err(KernelError::Invalid)
}

/// Captures a consistent read-only runtime snapshot into `(BoardProjectionContext, BoardProjectionRequest)`
/// for `S11_BOARD_PROJECTION`.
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
        for p in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            known_projects.push(p.id.clone());
            for a in &p.agents {
                known_agents.push(a.key.clone());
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
        let snaps: Vec<TaskSnapshot> = st.tasks.values().cloned().collect();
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
                rt.list_design_sessions(Some(pid))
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
    };
    let req = BoardProjectionRequest {
        mode,
        caller_agent_key: caller_agent_key.to_string(),
        project_id: project_id.map(ToString::to_string),
        root_task_id: opts.and_then(|o| o.root_task_id.map(ToString::to_string)),
        viewer_agent_key: opts.and_then(|o| o.viewer_agent_key.map(ToString::to_string)),
        section: opts.and_then(|o| o.section.map(ToString::to_string)),
        boot_check,
        include_tickets,
        history_limit: opts.and_then(|o| o.history_limit),
        history_offset: opts.map(|o| o.history_offset).unwrap_or(0),
        done_limit: opts.and_then(|o| o.done_limit),
        done_offset: opts.map(|o| o.done_offset).unwrap_or(0),
        deliverables_limit: opts.and_then(|o| o.deliverables_limit),
    };
    (ctx, req)
}

/// Authoritative S11 runtime entrypoint for `authoritative_status_projection`.
pub fn project_authoritative_status(rt: &KernelRuntime) -> AuthoritativeStatusProjection {
    let (ctx, req) = build_board_projection_inputs(
        rt,
        BoardProjectionMode::AuthoritativeStatus,
        "",
        None,
        None,
        false,
        false,
    );
    admit_board_projection(&ctx, req)
        .expect("AuthoritativeStatus projection admission must succeed")
        .authoritative_status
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
    admit_bug_view_projection(
        &ctx,
        BugViewProjectionRequest {
            project_id: project_id.map(ToString::to_string),
            kind_filter,
            include_closed,
            status_group: status_group.map(ToString::to_string),
            query: query.to_string(),
            limit,
            offset,
        },
    )
}

/// Projects Graph dead-upstream audit status and Stage-2 cleanup linkage via `S11_DEAD_UPSTREAM_AUDIT_PROJECTION`.
pub fn admit_dead_upstream_audit_projection(
    rt: &KernelRuntime,
    project_id: &str,
    dead_node_ids: Vec<String>,
) -> Result<DeadUpstreamGraphAuditView, KernelError> {
    let st = rt.read_state();
    let ctx = DeadUpstreamAuditProjectionContext {
        tasks: &st.tasks,
        active_ids: &st.active,
    };
    let req = DeadUpstreamAuditProjectionRequest {
        project_id: project_id.to_string(),
        dead_node_ids,
    };
    let res = s11_dead_upstream_audit_projection()
        .run(&ctx, req)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActiveIntakeRecord, CreateTrustLevel};
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{BugStatus, TaskStatus};

    fn isolated_runtime(tag: &str) -> (std::sync::Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ha-s11-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), dir)
    }

    #[test]
    fn authoritative_status_projection_includes_active_intake_overlay() {
        let (rt, dir) = isolated_runtime("auth-status");
        let ws = rt.create_workspace("s11-auth", dir.to_str().unwrap());
        let pid = ws.projects[0].id.clone();
        let explicit_key = format!("{pid}:explicit");

        let baseline = project_authoritative_status(&rt);
        assert_eq!(baseline.global.live_count, 0);

        {
            let mut st = rt.write_state();
            st.active_intakes.insert(
                "req-1".to_string(),
                ActiveIntakeRecord {
                    request_id: "req-1".to_string(),
                    agent_key: explicit_key.clone(),
                    project_id: pid.clone(),
                    text: "hello".to_string(),
                    stage: "thinking".to_string(),
                    attempt: 1,
                    task_id: None,
                    error: None,
                    created_at: "2026-12-15T00:00:00Z".to_string(),
                    updated_at: "2026-12-15T00:00:00Z".to_string(),
                },
            );
        }

        let updated = rt.authoritative_status_projection();
        assert_eq!(updated.global.live_count, 1);
        assert_eq!(updated.global.active_project_count, 1);
        assert_eq!(updated.projects[&pid].live_count, 1);
        assert!(updated.projects[&pid].is_busy);
        assert_eq!(updated.agents[&explicit_key].reasoning_count, 1);
        assert_eq!(updated.agents[&explicit_key].runtime_status, "busy");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_status_and_unified_state_enforce_foreign_project_isolation() {
        let (rt, dir) = isolated_runtime("scope-iso");
        let ws_a = rt.create_workspace("proj-a", dir.join("a").to_str().unwrap());
        let ws_b = rt.create_workspace("proj-b", dir.join("b").to_str().unwrap());
        let pid_a = ws_a.projects[0].id.clone();
        let pid_b = ws_b.projects[0].id.clone();

        let t_a = rt
            .create_task(
                TaskCreateInput {
                    title: "task-in-a".into(),
                    directive: "work a".into(),
                    project_id: Some(pid_a.clone()),
                    agent_key: Some(format!("{pid_a}:implicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let _t_b = rt
            .create_task(
                TaskCreateInput {
                    title: "task-in-b".into(),
                    directive: "work b".into(),
                    project_id: Some(pid_b.clone()),
                    agent_key: Some(format!("{pid_b}:implicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // Explicit caller in `pid_a` requesting `pid_b` is isolated back to `pid_a`.
        let scope = rt.scope_status(&format!("{pid_a}:explicit"), Some(&pid_b));
        assert_eq!(scope["project"]["id"], pid_a);
        assert_eq!(scope["tasksSummary"]["total"], 1);
        assert_eq!(scope["tasks"][0]["taskId"], t_a.task_id);

        let unified = rt.unified_state_snapshot_opts(&format!("{pid_a}:explicit"), Some(&pid_b), false);
        assert_eq!(unified["scope"]["project"]["id"], pid_a);
        assert_eq!(unified["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(unified["tasks"][0]["taskId"], t_a.task_id);
        assert_eq!(unified["board"]["waiting"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_center_board_section_uses_s11_board_projection() {
        let (rt, dir) = isolated_runtime("pc-board");
        let ws = rt.create_workspace("pc-proj", dir.to_str().unwrap());
        let pid = ws.projects[0].id.clone();

        let t_review = rt
            .create_task(
                TaskCreateInput {
                    title: "reviewable".into(),
                    directive: "check".into(),
                    project_id: Some(pid.clone()),
                    agent_key: Some(format!("{pid}:implicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        {
            let mut st = rt.write_state();
            if let Some(snap) = st.tasks.get_mut(&t_review.task_id) {
                snap.status = TaskStatus::ReadyForReview;
            }
        }

        let center = rt.project_center_projection_with_options(
            &pid,
            ProjectCenterOptions {
                section: Some("BOARD"),
                ..Default::default()
            },
        );
        assert_eq!(center["section"], "board");
        assert!(center.get("overview").is_none());
        assert_eq!(
            center["board"]["columns"]["pending_review"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            center["board"]["columns"]["pending_review"][0]["taskId"],
            t_review.task_id
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_bug_view_filters_active_and_closed_status_groups() {
        let (rt, dir) = isolated_runtime("bug-view");
        let ws = rt.create_workspace("bug-proj", dir.to_str().unwrap());
        let pid = ws.projects[0].id.clone();

        let open_bug = rt
            .create_bug(
                Some(&pid),
                BugKind::Bug,
                "[P1] Active defect",
                "still open",
                Some("p1"),
                Some("test"),
                Vec::new(),
                Vec::new(),
                "user",
            )
            .unwrap();
        let closed_bug = rt
            .create_bug(
                Some(&pid),
                BugKind::Bug,
                "[P2] Discarded defect",
                "obsolete",
                Some("p2"),
                Some("test"),
                Vec::new(),
                Vec::new(),
                "user",
            )
            .unwrap();
        let _ = crate::subjects::s2_archive::update_bug_via_chip(
            &rt,
            &closed_bug.bug_id,
            Some(BugStatus::Closed),
            None,
            None,
            None,
            None,
            true,
            None,
            "user",
        )
        .unwrap();

        let active_view = project_bug_view(
            &rt,
            Some(&pid),
            None,
            true,
            Some("active"),
            "",
            None,
            0,
        )
        .unwrap();
        assert_eq!(active_view.total_matched, 1);
        assert_eq!(active_view.items[0].bug.bug_id, open_bug.bug_id);
        assert_eq!(active_view.items[0].bug.status, BugStatus::Open);

        let closed_view = project_bug_view(
            &rt,
            Some(&pid),
            None,
            true,
            Some("closed"),
            "",
            None,
            0,
        )
        .unwrap();
        assert_eq!(closed_view.total_matched, 1);
        assert_eq!(closed_view.items[0].bug.bug_id, closed_bug.bug_id);
        assert_eq!(closed_view.items[0].bug.status, BugStatus::Closed);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
