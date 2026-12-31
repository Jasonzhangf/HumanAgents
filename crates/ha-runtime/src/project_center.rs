//! Thin host I/O & read-snapshot driver for the Project Center (`GET /api/projects/{project_id}/center`
//! and `GET /api/query/project/center`).
//!
//! All discrete topology indexing, overview/board synthesis, dual Business/Runtime member ranking,
//! DAG critical-path computation, and dead-upstream audit overlays run through pure compiled
//! `S11` `CompositeChip` circuits (`S11BoardProjection`, `S11ProjectOverview`,
//! `S11MemberDualStatus`, `S11ExecutionGraph`) in `ha_operators::subjects::s11_projection`.

use super::*;
use ha_operators::subjects::s11_projection::{
    resolve_section_routing, s11_board_projection, s11_execution_graph, s11_member_dual_status,
    s11_project_board, s11_project_overview, ProjectBoardRequest, ProjectCenterReadContext,
    ProjectCenterTaskEntry, ProjectExecutionGraphRequest, ProjectMemberStatusRequest,
    ProjectOverviewRequest,
};
use ha_types::BoardProjectionMode;
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashMap;
use std::path::Path;
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Default)]
pub struct ProjectCenterOptions<'a> {
    pub root_task_id: Option<&'a str>,
    pub viewer_agent_key: Option<&'a str>,
    pub section: Option<&'a str>,
    pub since_version: Option<&'a str>,
    pub history_limit: Option<usize>,
    pub history_offset: usize,
    pub done_limit: Option<usize>,
    pub done_offset: usize,
    pub deliverables_limit: Option<usize>,
}

fn probe_project_requirements_goal(project_cwd: Option<&str>) -> Option<(String, String)> {
    let cwd = parse_gate::first_non_empty(&[project_cwd.as_deref()])?;
    let base = Path::new(cwd);

    for priority in 1..=ha_operators::project_center_op::requirements_doc_candidate_count() {
        let Some(cand_row) =
            ha_operators::project_center_op::requirements_doc_candidate(priority)
        else {
            continue;
        };
        let cand_path = base.join(cand_row.rel_path);
        if cand_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&cand_path) {
                if let Some(goal) = ha_operators::project_center_op::extract_requirements_goal_from_doc(
                    cand_row.format,
                    &raw,
                ) {
                    return Some((goal, cand_path.display().to_string()));
                }
            }
        }
    }
    None
}

fn resolve_existing_report_file(
    rp: &str,
    task_cwd: Option<&str>,
    project_cwd: &str,
    data_root: &Path,
) -> Option<std::path::PathBuf> {
    let trimmed = rp.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    if let Some(cwd) = parse_gate::first_non_empty(&[task_cwd.as_deref()]) {
        let cand = Path::new(cwd).join(trimmed);
        if cand.is_file() {
            return Some(cand);
        }
    }
    let proj_trimmed = project_cwd.trim();
    if !proj_trimmed.is_empty() {
        let cand = Path::new(proj_trimmed).join(trimmed);
        if cand.is_file() {
            return Some(cand);
        }
    }
    let data_cand = data_root.join(trimmed);
    if data_cand.is_file() {
        return Some(data_cand);
    }
    None
}

impl KernelRuntime {
    fn resolve_deliverable_content_and_availability(
        &self,
        snap: &TaskSnapshot,
        report_path: Option<&str>,
        project_cwd: &str,
    ) -> (Option<String>, bool) {
        let real_report_file = report_path.and_then(|rp| {
            resolve_existing_report_file(
                rp,
                snap.workspace_cwd.as_deref(),
                project_cwd,
                &self.config.data_root,
            )
        });
        let real_report_exists = real_report_file.is_some();
        let report_stamp = real_report_file
            .as_ref()
            .and_then(|p| ha_store::file_stamp(p));
        let journal_path = self.store.journal_path(&snap.task_id);
        let eligible_for_journal_fallback =
            ha_operators::project_center_op::project_center_deliverable_journal_fallback_eligible(
                snap.status,
                snap.delivery_outcome,
            );
        let journal_stamp = if eligible_for_journal_fallback {
            ha_store::file_stamp(&journal_path)
        } else {
            None
        };
        // The chat conclusion card (`isTaskConclusion=true`, written on every canonical close)
        // is the user-facing deliverable; Project Center must read the same record the chat
        // window shows instead of guessing from raw model text.
        let resolved_sid = self.resolve_task_session_id(Some(&snap.task_id));
        let chat_sid = ha_types::normalize_session_id(
            snap.session_id.as_deref().or(resolved_sid.as_deref()),
        );
        let chat_path = self.chat_path_for_session(
            snap.agent_key.as_deref().or(snap.current_owner.as_deref()),
            Some(&chat_sid),
        );
        let chat_stamp = ha_store::file_stamp(&chat_path);

        {
            let guard = self
                .projection_caches
                .deliverable_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(&snap.task_id) {
                if hit.updated_at == snap.updated_at
                    && hit.owner_epoch == snap.owner_epoch
                    && hit.report_stamp == report_stamp
                    && hit.journal_stamp == journal_stamp
                    && hit.chat_stamp == chat_stamp
                {
                    return (hit.deliverable_content.clone(), hit.full_content_available);
                }
            }
        }

        let from_report = real_report_file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let from_conclusion = self
            .store
            .replay_fold(&chat_path, None::<String>, |latest, e| {
                if e.kind == "chat.message"
                    && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
                    && e.data.get("taskId").and_then(Value::as_str) == Some(snap.task_id.as_str())
                {
                    if let Some(txt) = e
                        .data
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        *latest = Some(txt.to_string());
                    }
                }
            })
            .filter(|s| !s.trim().is_empty());

        let from_compressed = snap
            .checkpoint
            .as_ref()
            .and_then(|c| c.compressed.as_ref())
            .and_then(|cm| cm.result.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let from_output = {
            let out = snap.output.trim();
            (!out.is_empty()).then(|| out.to_string())
        };

        let from_model_text = if from_report.is_none()
            && from_conclusion.is_none()
            && from_compressed.is_none()
            && from_output.is_none()
            && eligible_for_journal_fallback
        {
            self.store
                .replay_fold(&journal_path, None::<String>, |latest, e| {
                    if e.kind == "model.text" {
                        if let Some(txt) = e
                            .data
                            .get("text")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            *latest = Some(txt.to_string());
                        }
                    }
                })
        } else {
            None
        };

        let deliverable_content =
            ha_operators::project_center_op::select_project_center_deliverable_content(
                from_report,
                from_conclusion,
                from_compressed,
                from_output,
            )
            .or(from_model_text);
        let full_content_available = real_report_exists || deliverable_content.is_some();
        {
            let mut guard = self
                .projection_caches
                .deliverable_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let max_deliverable_cache = if self.power_mode_config().enabled {
                128
            } else {
                4_096
            };
            if guard.len() >= max_deliverable_cache && !guard.contains_key(&snap.task_id) {
                guard.clear();
            }
            guard.insert(
                snap.task_id.clone(),
                crate::projection::DeliverableMemoEntry {
                    updated_at: snap.updated_at.clone(),
                    owner_epoch: snap.owner_epoch,
                    journal_stamp,
                    report_stamp,
                    chat_stamp,
                    deliverable_content: deliverable_content.clone(),
                    full_content_available,
                },
            );
        }
        (deliverable_content, full_content_available)
    }

    /// Single authoritative projection for the Project Center (`Overview`, `Board`, `Members`, `Graph`).
    pub fn project_center_projection(
        &self,
        project_id: &str,
        root_task_id: Option<&str>,
        viewer_agent_key: Option<&str>,
    ) -> Value {
        self.project_center_projection_with_options(
            project_id,
            ProjectCenterOptions {
                root_task_id,
                viewer_agent_key,
                ..Default::default()
            },
        )
    }

    pub fn project_center_projection_with_options(
        &self,
        project_id: &str,
        opts: ProjectCenterOptions<'_>,
    ) -> Value {
        self.project_center_data(project_id, opts, false)
    }

    pub(crate) fn boot_graph_inputs(&self) -> Vec<(String, Value)> {
        let local = self.local_node_id();
        let projects: std::collections::BTreeSet<String> = self
            .read_workspaces()
            .workspaces
            .workspaces
            .iter()
            .filter(|w| w.machine_id.as_ref().is_none_or(|id| id == &local))
            .flat_map(|w| &w.projects)
            .filter(|p| {
                let explicit = ha_types::default_explicit_agent_for_project(&p.id);
                !ha_types::is_global_project(&p.id)
                    && p.agents.iter().any(|a| a.live && a.key == explicit)
            })
            .map(|p| p.id.clone())
            .collect();
        projects
            .into_iter()
            .filter_map(|id| {
                let opts = ProjectCenterOptions {
                    section: Some("graph"),
                    ..Default::default()
                };
                let facts = self.project_center_data(&id, opts, true);
                (!facts.is_null()).then_some((id, facts))
            })
            .collect()
    }

    fn project_center_data(
        &self,
        project_id: &str,
        opts: ProjectCenterOptions<'_>,
        boot_check: bool,
    ) -> Value {
        let normalized_pid =
            ha_operators::project_center_op::normalize_project_center_pid(project_id);
        let pid = normalized_pid.as_str();
        let routing = resolve_section_routing(opts.section).expect("BOARD_SECTION_ROUTING_TABLE");
        let section_key = routing.section.as_str();
        let need_overview = routing.need_overview;
        let need_board = routing.need_board;
        let need_members = routing.need_members;
        let need_graph = routing.need_graph;
        let root_filter_str =
            ha_operators::project_center_op::normalize_project_center_root_filter(opts.root_task_id);
        let root_filter = root_filter_str.as_deref();
        let tasks_version = self.tasks_version();

        let is_global_ceo_scope = ha_types::is_global_project(pid) && !boot_check;

        // Phase 1: Lightweight monotonic watermark & idle `boot_check` short-circuit
        // strictly BEFORE running `S11BoardProjection` or scanning task journals.
        let (
            project_name,
            project_cwd,
            registered_agents,
            global_agent_live_map,
            active_set,
            board_hint_root_id,
            project_names_by_id,
            total_managed_projects,
        ) = {
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            let scope = ha_operators::project_center_op::resolve_project_center_scope(
                &ws_st.workspaces,
                pid,
            );
            let name = scope.project_name;
            let cwd = scope.project_cwd;
            let agents = scope.registered_agents;
            let global_live = scope.global_agent_live_map;
            let project_names_by_id = scope.project_names_by_id;
            let total_managed_projects = scope.total_managed_projects;

            let prefix = format!("{pid}:");
            let cwd_opt = (!cwd.trim().is_empty()).then_some(cwd.as_str());
            let matching = st.tasks.values().filter(|snap| {
                let scope_match = is_global_ceo_scope
                    || Self::task_matches_project_in_state(
                        snap,
                        Some(pid),
                        Some(prefix.as_str()),
                        cwd_opt,
                    )
                    || Self::resolve_task_owning_project_in_state(&ws_st, &st, snap, None) == pid;
                scope_match
                    && ha_operators::project_center_op::project_center_task_visible(snap)
            });

            if boot_check {
                (
                    name,
                    cwd,
                    agents,
                    global_live,
                    st.active.clone(),
                    None,
                    project_names_by_id,
                    total_managed_projects,
                )
            } else {
                let mut matched_snaps: Vec<&TaskSnapshot> = matching.map(|v| v.as_ref()).collect();
                matched_snaps.sort_by(|a, b| a.task_id.cmp(&b.task_id));

                let hint_root_id = if need_board {
                    ha_operators::project_center_op::pick_project_center_board_hint_root_id(
                        &matched_snaps,
                        root_filter,
                    )
                } else {
                    root_filter.map(ToString::to_string)
                };
                (
                    name,
                    cwd,
                    agents,
                    global_live,
                    st.active.clone(),
                    hint_root_id,
                    project_names_by_id,
                    total_managed_projects,
                )
            }
        };

        let live_agents_count = registered_agents.iter().filter(|a| a.live).count();
        let cluster_state = if !boot_check {
            Some(self.cluster_status())
        } else {
            None
        };
        let cluster_ver = match cluster_state.as_ref() {
            Some(cs) if is_global_ceo_scope => {
                let online = cs.peers.values().filter(|p| p.online).count();
                let live_sum: usize = cs.peers.values().map(|p| p.live_tasks).sum();
                let wait_sum: usize = cs.peers.values().map(|p| p.waiting_tasks).sum();
                let open_sum: usize = cs.peers.values().map(|p| p.open_tickets).sum();
                format!("c{}-{online}-{live_sum}-{wait_sum}-{open_sum}", cs.sync_version)
            }
            _ => "c0".to_string(),
        };

        let patrol_cards = if need_overview && !boot_check {
            let filter_pid = (!is_global_ceo_scope).then_some(pid);
            self.project_patrol_jobs_for_overview(filter_pid)
        } else {
            Vec::new()
        };
        let patrol_live = patrol_cards
            .iter()
            .filter(|c| c.get("isLiveRunning").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let patrol_max_ts = patrol_cards
            .iter()
            .flat_map(|c| {
                [
                    c.get("updatedAt").and_then(Value::as_str),
                    c.get("lastRunAt").and_then(Value::as_str),
                    c.get("lastChangedAt").and_then(Value::as_str),
                ]
            })
            .flatten()
            .max()
            .unwrap_or("-");

        let design_sessions = if need_overview && !boot_check {
            let filter_pid = (!is_global_ceo_scope).then_some(pid);
            self.list_design_sessions(filter_pid)
        } else {
            Vec::new()
        };
        let design_max_ts = design_sessions
            .iter()
            .map(|d| d.updated_at.as_str())
            .max()
            .unwrap_or("-");

        let (board_len, board_mtime_ns) = if need_board && !boot_check {
            if let Some(rid) = board_hint_root_id.as_deref() {
                std::fs::metadata(self.swarm_board_path(rid))
                    .ok()
                    .map(|m| {
                        let mtime = m
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        (m.len(), mtime)
                    })
                    .unwrap_or((0, 0))
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };

        let swarm_concurrency_val = self.project_swarm_concurrency_json(Some(pid));
        let conc_ver = format!(
            "{}-{}-{}-{}",
            swarm_concurrency_val
                .get("highConcurrency")
                .and_then(Value::as_bool)
                .unwrap_or(false) as u8,
            swarm_concurrency_val
                .get("maxConcurrency")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            swarm_concurrency_val
                .get("globalMaxConcurrency")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            swarm_concurrency_val
                .get("berserkMode")
                .and_then(Value::as_bool)
                .unwrap_or(false) as u8,
        );

        let project_version = format!(
            "{pid}:{section_key}:g{}-p{total_managed_projects}-r{}-h{}-{}-d{}-{}-dl{}-t{}-a{}-ag{}/{}-{cluster_ver}-pt{}/{patrol_live}/{patrol_max_ts}-ds{}/{design_max_ts}-b{board_len}/{board_mtime_ns}-{conc_ver}",
            is_global_ceo_scope as u8,
            root_filter.unwrap_or("-"),
            opts.history_limit.unwrap_or(0),
            opts.history_offset,
            opts.done_limit.unwrap_or(0),
            opts.done_offset,
            opts.deliverables_limit.unwrap_or(0),
            tasks_version,
            active_set.len(),
            live_agents_count,
            registered_agents.len(),
            patrol_cards.len(),
            design_sessions.len(),
        );
        if !boot_check
            && opts.history_offset == 0
            && opts.done_offset == 0
            && opts
                .since_version
                .map(str::trim)
                .is_some_and(|sv| !sv.is_empty() && sv == project_version)
        {
            return json!({
                "ok": true,
                "unchanged": true,
                "projectId": pid,
                "projectName": project_name,
                "rootTaskId": root_filter,
                "section": section_key,
                "tasksVersion": tasks_version,
                "projectVersion": project_version,
            });
        }

        // Phase 2: Project-scoped `S11BoardProjection` + single-pass cold context assembly.
        let (board_ctx, board_req) = self.build_board_projection_inputs(
            BoardProjectionMode::ProjectCenter,
            opts.viewer_agent_key.unwrap_or(""),
            Some(pid),
            Some(&opts),
            false,
            boot_check,
        );
        let admitted = s11_board_projection().run(&board_ctx, board_req)
            .expect("ProjectCenter projection admission must succeed");
        let s11_facts_by_id: HashMap<&str, &ha_types::ProjectedTaskBoardFacts> = admitted
            .projected_tasks()
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();

        let agent_live_map: HashMap<String, bool> = registered_agents
            .iter()
            .map(|a| (a.key.clone(), a.live))
            .collect();

        let mut raw_snaps: Vec<TaskSnapshot> = board_ctx
            .tasks
            .into_iter()
            .filter(|snap| {
                ha_operators::project_center_op::project_center_task_visible(snap)
            })
            .collect();
        raw_snaps.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        let mut projected_tasks: Vec<ProjectedTask> = self.project_tasks_batch(raw_snaps);
        projected_tasks.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));

        let entries: Vec<ProjectCenterTaskEntry> = {
            let st = self.read_scheduler();
            projected_tasks
                .into_iter()
                .map(|pt| {
                    let fact = s11_facts_by_id.get(pt.snapshot.task_id.as_str());
                    let (awaits_review, center_column) =
                        ha_operators::project_center_op::project_center_entry_board_state(
                            fact.copied(),
                        );
                    let inference_paused = if boot_check {
                        Self::is_task_inference_paused_in_state(&st, &pt.snapshot)
                    } else {
                        false
                    };
                    let (approver_live, approver_paused) = if boot_check {
                        if let Some(ref ap) = pt.snapshot.pending_approval {
                            let key = ap.current_approver.as_str();
                            let live = global_agent_live_map
                                .get(key)
                                .copied()
                                .or_else(|| agent_live_map.get(key).copied());
                            (live, st.inference_pause.paused_agents.contains_key(key))
                        } else {
                            (None, false)
                        }
                    } else {
                        (None, false)
                    };
                    ProjectCenterTaskEntry {
                        snapshot: pt.snapshot,
                        runtime_status: pt.runtime_status,
                        semantic_stage: pt.semantic_stage,
                        waiting_on_timer: pt.waiting_on_timer,
                        waiting_on_managed_exec: pt.waiting_on_managed_exec,
                        running_managed_exec_count: pt.running_managed_exec_count,
                        provider_id: pt.live_stats.provider_id.clone(),
                        model: pt.live_stats.model.clone(),
                        total_tokens: pt.live_stats.total_tokens,
                        live_stats: pt.live_stats.clone(),
                        last_step_label: pt.live_stats.last_step_label.clone(),
                        last_activity_at: if !pt.last_execution_at.is_empty() {
                            pt.last_execution_at
                        } else {
                            pt.last_activity_at
                        },
                        available_operations: pt.available_operations,
                        awaits_review,
                        center_column,
                        inference_paused,
                        approver_live,
                        approver_paused,
                    }
                })
                .collect()
        };

        let req_goal_probe = if need_overview && !boot_check {
            probe_project_requirements_goal(Some(&project_cwd))
        } else {
            None
        };

        let (local_node_id, cluster_nodes) = if let Some(cs) = cluster_state {
            let mut nodes = Vec::with_capacity(1 + cs.peers.len());
            nodes.push(json!({
                "nodeId": cs.local_node_id,
                "role": cs.role,
                "online": true,
                "liveTasks": active_set.len(),
                "projectCount": total_managed_projects,
                "isLocal": true,
            }));
            for peer in cs.peers.values() {
                nodes.push(json!({
                    "nodeId": peer.node_id,
                    "role": peer.role,
                    "online": peer.online,
                    "liveTasks": peer.live_tasks,
                    "waitingTasks": peer.waiting_tasks,
                    "openTickets": peer.open_tickets,
                    "projectCount": peer.projects.len(),
                    "isLocal": false,
                }));
            }
            (cs.local_node_id, nodes)
        } else {
            ("local".to_string(), Vec::new())
        };

        let mut read_ctx = ProjectCenterReadContext::new(
            ha_operators::subjects::s11_project_center::ProjectCenterReadContextInput {
                project_id: pid.to_string(),
                project_name: project_name.clone(),
                viewer_agent_key: admitted.viewer_agent_key().to_string(),
                root_filter: admitted.root_task_id().map(ToString::to_string),
                boot_check,
                history_limit: admitted.history_limit(),
                history_offset: admitted.history_offset(),
                done_limit: admitted.done_limit(),
                done_offset: admitted.done_offset(),
                deliverables_limit: admitted.deliverables_limit(),
                active_set,
                agent_live_map,
                tasks: entries,
                design_sessions,
                requirements_goal_probe: req_goal_probe,
            },
        )
        .with_scope_metadata(
            local_node_id,
            project_names_by_id,
            cluster_nodes,
            total_managed_projects,
        );

        if boot_check {
            let boot_out = s11_execution_graph().run(
                &read_ctx,
                ProjectExecutionGraphRequest {
                    include_full_graph: false,
                    boot_check: true,
                },
            )
            .expect("S11ExecutionGraph boot_check");
            return boot_out.boot_graph.unwrap_or(Value::Null);
        }

        // Pre-populate cached deliverables ONLY for visible page targets (never off-page tasks).
        if need_overview || need_board {
            for (tid, report_path) in
                read_ctx.visible_deliverable_targets(need_overview, need_board)
            {
                if let Some(snap) = read_ctx.snaps_by_id.get(&tid) {
                    let task_cwd = snap
                        .workspace_cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&project_cwd);
                    let resolved = self.resolve_deliverable_content_and_availability(
                        snap,
                        report_path.as_deref(),
                        task_cwd,
                    );
                    read_ctx.deliverables_by_task_id.insert(tid, resolved);
                }
            }
        }

        // Phase 3: Run pure compiled S11 read-model `CompositeChip` circuits.
        let mut leaders: Option<Vec<Value>> = None;
        let overview_val = if need_overview {
            let out = s11_project_overview()
                .run(
                    &read_ctx,
                    ProjectOverviewRequest {
                        include_overview: true,
                    },
                )
                .expect("S11ProjectOverview");
            leaders = Some(out.leaders);
            out.overview
        } else {
            None
        };
        let board_val = if need_board {
            let out = s11_project_board()
                .run(&read_ctx, ProjectBoardRequest { include_board: true })
                .expect("S11ProjectBoard");
            leaders = Some(out.leaders);
            out.board
        } else {
            None
        };
        let leaders = leaders.unwrap_or_else(|| read_ctx.indexed_topology().leaders_json.clone());

        let swarm_board_val = if need_board {
            let topo = read_ctx.indexed_topology();
            let swarm_board_root_id = admitted
                .root_task_id()
                .map(ToString::to_string)
                .or_else(|| {
                    topo.active_root_indices
                        .first()
                        .map(|&i| read_ctx.tasks[i].snapshot.task_id.clone())
                })
                .or_else(|| {
                    topo.root_indices
                        .first()
                        .map(|&i| read_ctx.tasks[i].snapshot.task_id.clone())
                });
            Some(match swarm_board_root_id.as_deref() {
                Some(rid) => self.read_swarm_board(rid, None, None, 100, true),
                None => json!({
                    "ok": true,
                    "rootTaskId": Value::Null,
                    "headSeq": 0,
                    "totalMessages": 0,
                    "messages": [],
                    "screenshots": [],
                    "roster": [],
                }),
            })
        } else {
            None
        };

        let members_val = if need_members {
            Some(
                s11_member_dual_status().run(&read_ctx, ProjectMemberStatusRequest::default())
                    .expect("S11MemberDualStatus")
                    .members,
            )
        } else {
            None
        };

        let graph_val = if need_graph {
            s11_execution_graph().run(
                &read_ctx,
                ProjectExecutionGraphRequest {
                    include_full_graph: true,
                    boot_check: false,
                },
            )
            .expect("S11ExecutionGraph")
            .graph
        } else if need_board {
            Some(json!({ "leaders": leaders }))
        } else {
            None
        };

        let mut resp = serde_json::Map::new();
        resp.insert("ok".into(), Value::Bool(true));
        resp.insert("unchanged".into(), Value::Bool(false));
        resp.insert("projectId".into(), json!(pid));
        resp.insert("projectName".into(), json!(project_name));
        resp.insert("rootTaskId".into(), json!(admitted.root_task_id()));
        resp.insert("section".into(), json!(section_key));
        resp.insert("tasksVersion".into(), json!(admitted.tasks_version()));
        resp.insert("projectVersion".into(), json!(project_version));
        resp.insert("swarmConcurrency".into(), swarm_concurrency_val);
        if let Some(mut ov) = overview_val {
            if let Some(obj) = ov.as_object_mut() {
                obj.insert("patrols".into(), json!(patrol_cards));
            }
            resp.insert("overview".into(), ov);
        }
        if let Some(bd) = board_val {
            resp.insert("board".into(), bd);
        }
        if let Some(sb) = swarm_board_val {
            resp.insert("swarmBoard".into(), sb);
        }
        if let Some(mb) = members_val {
            resp.insert("members".into(), mb);
        }
        if let Some(gr) = graph_val {
            resp.insert("graph".into(), gr);
        }
        Value::Object(resp)
    }
}
