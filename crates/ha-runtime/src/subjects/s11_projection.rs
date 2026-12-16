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
use ha_operators::subjects::s11_projection::{
    s11_board_projection, s11_bug_view_projection, s11_dead_upstream_audit_projection,
    s11_execution_graph, s11_member_dual_status, s11_project_overview,
    AdmittedProjectExecutionGraph, AdmittedProjectMembers, AdmittedProjectOverview,
    ProjectCenterReadContext, ProjectExecutionGraphRequest, ProjectMemberStatusRequest,
    ProjectOverviewRequest,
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

/// Runtime bridge (`prepare_project_overview_projection`) executing `S11_PROJECT_OVERVIEW`.
pub fn admit_project_overview(
    ctx: &ProjectCenterReadContext,
    req: ProjectOverviewRequest,
) -> Result<AdmittedProjectOverview, KernelError> {
    s11_project_overview()
        .run(ctx, req)
        .map_err(KernelError::Invalid)
}

/// Runtime bridge (`prepare_member_dual_status_projection`) executing `S11_MEMBER_DUAL_STATUS`.
pub fn admit_member_dual_status(
    ctx: &ProjectCenterReadContext,
    req: ProjectMemberStatusRequest,
) -> Result<AdmittedProjectMembers, KernelError> {
    s11_member_dual_status()
        .run(ctx, req)
        .map_err(KernelError::Invalid)
}

/// Runtime bridge (`prepare_execution_graph_projection`) executing `S11_EXECUTION_GRAPH`.
pub fn admit_execution_graph(
    ctx: &ProjectCenterReadContext,
    req: ProjectExecutionGraphRequest,
) -> Result<AdmittedProjectExecutionGraph, KernelError> {
    s11_execution_graph()
        .run(ctx, req)
        .map_err(KernelError::Invalid)
}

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

        let unified =
            rt.unified_state_snapshot_opts(&format!("{pid_a}:explicit"), Some(&pid_b), false);
        assert_eq!(unified["scope"]["project"]["id"], pid_a);
        assert_eq!(unified["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(unified["tasks"][0]["taskId"], t_a.task_id);
        assert_eq!(unified["board"]["waiting"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_center_board_section_uses_s11_board_projection_and_short_circuits_since_version() {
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

        let ver = center["projectVersion"].as_str().unwrap().to_string();
        let unchanged = rt.project_center_projection_with_options(
            &pid,
            ProjectCenterOptions {
                section: Some("BOARD"),
                since_version: Some(&ver),
                ..Default::default()
            },
        );
        assert_eq!(unchanged["unchanged"], true);
        assert_eq!(unchanged["projectVersion"], ver);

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

        let active_view =
            project_bug_view(&rt, Some(&pid), None, true, Some("active"), "", None, 0).unwrap();
        assert_eq!(active_view.total_matched, 1);
        assert_eq!(active_view.items[0].bug.bug_id, open_bug.bug_id);
        assert_eq!(active_view.items[0].bug.status, BugStatus::Open);

        let closed_view =
            project_bug_view(&rt, Some(&pid), None, true, Some("closed"), "", None, 0).unwrap();
        assert_eq!(closed_view.total_matched, 1);
        assert_eq!(closed_view.items[0].bug.bug_id, closed_bug.bug_id);
        assert_eq!(closed_view.items[0].bug.status, BugStatus::Closed);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_center_all_sections_unify_overview_members_graph_and_dead_upstream_audit() {
        let (rt, dir) = isolated_runtime("pc-all-chips");
        let ws = rt.create_workspace("pc-full", dir.to_str().unwrap());
        let pid = ws.projects[0].id.clone();

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "Root delivery pipeline".into(),
                    directive: "deliver milestone".into(),
                    project_id: Some(pid.clone()),
                    agent_key: Some(format!("{pid}:implicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let failed_upstream = rt
            .create_task(
                TaskCreateInput {
                    title: "Upstream schema migration".into(),
                    directive: "migrate schema".into(),
                    project_id: Some(pid.clone()),
                    parent_task_id: Some(root.task_id.clone()),
                    agent_key: Some(format!("{pid}:worker")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let blocked_child = rt
            .create_task(
                TaskCreateInput {
                    title: "Downstream consumer".into(),
                    directive: "consume schema".into(),
                    project_id: Some(pid.clone()),
                    parent_task_id: Some(root.task_id.clone()),
                    depends_on: vec![failed_upstream.task_id.clone()],
                    agent_key: Some(format!("{pid}:worker")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        {
            let mut st = rt.write_state();
            if let Some(u) = st.tasks.get_mut(&failed_upstream.task_id) {
                u.status = TaskStatus::Failed;
                u.stage = Some(ha_types::TaskStage::Closed);
            }
            if let Some(b) = st.tasks.get_mut(&blocked_child.task_id) {
                b.status = TaskStatus::Waiting;
                b.stage = Some(ha_types::TaskStage::Executing);
            }
        }

        let audit_res = rt
            .dispatch_dead_upstream_audit(&pid, std::slice::from_ref(&blocked_child.task_id), None)
            .unwrap();
        assert_eq!(audit_res["ok"], true);
        let audit_tid = audit_res["auditTaskId"].as_str().unwrap().to_string();

        let full = rt.project_center_projection_with_options(
            &pid,
            ProjectCenterOptions {
                section: Some("all"),
                ..Default::default()
            },
        );
        assert_eq!(full["ok"], true);
        assert_eq!(full["unchanged"], false);
        assert_eq!(full["section"], "all");
        assert!(full["overview"]["goal"]["title"].is_string());
        assert!(full["overview"]["kpis"]["waiting"].as_u64().unwrap() >= 1);
        assert!(full["board"]["counts"]["all"].as_u64().unwrap() >= 3);
        assert!(full["members"]["management"].is_array());
        assert!(full["members"]["execution"].is_array());
        assert!(full["graph"]["nodes"].as_array().unwrap().len() >= 3);
        assert!(full["graph"]["edges"].as_array().unwrap().len() >= 2);
        assert_eq!(full["graph"]["deadUpstreamAudit"]["auditTaskId"], audit_tid);

        let blocked_node = full["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["taskId"] == blocked_child.task_id)
            .unwrap();
        assert_eq!(blocked_node["deadProducer"], true);
        assert_eq!(blocked_node["deadUpstreamAudit"]["auditTaskId"], audit_tid);

        let ver = full["projectVersion"].as_str().unwrap().to_string();
        let hit = rt.project_center_projection_with_options(
            &pid,
            ProjectCenterOptions {
                section: Some("all"),
                since_version: Some(&ver),
                ..Default::default()
            },
        );
        assert_eq!(hit["unchanged"], true);
        assert_eq!(hit["projectVersion"], ver);

        // Verify `S11ExecutionGraph` `boot_check` mode prunes finished siblings while keeping live blockers.
        {
            let mut st = rt.write_state();
            let explicit = ha_types::default_explicit_agent_for_project(&pid);
            for w in &mut st.workspaces.workspaces {
                for p in &mut w.projects {
                    if p.id == pid {
                        for a in &mut p.agents {
                            if a.key == explicit {
                                a.live = true;
                            }
                        }
                    }
                }
            }
            let mut closed_child = root.clone();
            closed_child.parent_task_id = Some(root.task_id.clone());
            closed_child.status = TaskStatus::Succeeded;
            closed_child.stage = Some(ha_types::TaskStage::Closed);
            for i in 0..160 {
                closed_child.task_id = format!("finished-boot-{i}");
                st.tasks.insert(closed_child.task_id.clone(), closed_child.clone());
            }
        }
        let boot_inputs = rt.boot_graph_inputs();
        let (_, boot_facts) = boot_inputs
            .iter()
            .find(|(id, _)| id == &pid)
            .expect("boot_graph_inputs includes active project");
        assert!(!boot_facts.to_string().contains("finished-boot-"));
        assert!(boot_facts.to_string().contains(&failed_upstream.task_id));
        let boot_blocked = boot_facts["graphs"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["nodes"].as_array().unwrap())
            .find(|n| n["taskId"] == blocked_child.task_id)
            .unwrap();
        assert_eq!(boot_blocked["deadProducer"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
