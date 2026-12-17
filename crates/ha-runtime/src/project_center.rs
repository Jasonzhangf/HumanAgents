//! Thin host I/O & read-snapshot driver for the Project Center (`GET /api/projects/{project_id}/center`
//! and `GET /api/query/project/center`).
//!
//! All discrete topology indexing, overview/board synthesis, dual Business/Runtime member ranking,
//! DAG critical-path computation, and dead-upstream audit overlays run through pure compiled
//! `S11` `CompositeChip` circuits (`S11BoardProjection`, `S11ProjectOverview`,
//! `S11MemberDualStatus`, `S11ExecutionGraph`) in `ha_operators::subjects::s11_projection`.

use super::*;
use crate::subjects::s11_projection::build_board_projection_inputs;
use ha_operators::project_center_op::ProjectCenterBoardColumn;
use ha_operators::subjects::s11_projection::{
    resolve_section_routing, s11_board_projection, s11_execution_graph, s11_member_dual_status,
    s11_project_overview, ProjectCenterReadContext, ProjectCenterTaskEntry,
    ProjectExecutionGraphRequest, ProjectMemberStatusRequest, ProjectOverviewRequest,
};
use ha_types::{BoardProjectionMode, ProjectedCenterColumnKind};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;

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
    let cwd = project_cwd.map(str::trim).filter(|s| !s.is_empty())?;
    let base = Path::new(cwd);

    let appsdk_req = base.join(".appsdk").join("requirements.json");
    if appsdk_req.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&appsdk_req) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                let title = val
                    .get("title")
                    .or_else(|| val.get("goal"))
                    .or_else(|| val.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        val.get("requirements")
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(|item| {
                                item.get("title")
                                    .or_else(|| item.get("summary"))
                                    .or_else(|| item.get("id"))
                                    .and_then(Value::as_str)
                            })
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                    .or_else(|| {
                        let changes = val.get("changes").and_then(Value::as_array)?;
                        changes
                            .iter()
                            .rev()
                            .filter_map(|chg| chg.get("result"))
                            .find(|res| {
                                res.get("status")
                                    .and_then(Value::as_str)
                                    .map(|s| s.eq_ignore_ascii_case("active"))
                                    .unwrap_or(false)
                            })
                            .and_then(|res| {
                                res.get("text")
                                    .and_then(Value::as_str)
                                    .and_then(|txt| {
                                        txt.lines()
                                            .map(str::trim)
                                            .find(|l| !l.is_empty())
                                            .map(|l| l.chars().take(120).collect::<String>())
                                    })
                                    .or_else(|| {
                                        res.get("requirement_id")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(ToString::to_string)
                                    })
                            })
                            .or_else(|| {
                                changes
                                    .iter()
                                    .rev()
                                    .filter_map(|chg| {
                                        chg.get("request")
                                            .and_then(|req| req.get("project_id"))
                                            .and_then(Value::as_str)
                                    })
                                    .map(str::trim)
                                    .find(|s| !s.is_empty())
                                    .map(ToString::to_string)
                            })
                    })
                    .or_else(|| {
                        val.get("project_id")
                            .or_else(|| val.get("projectId"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    });
                if let Some(t) = title {
                    return Some((t, appsdk_req.display().to_string()));
                }
            }
        }
    }

    for rel in ["docs/requirements.md", "REQUIREMENTS.md"] {
        let cand = base.join(rel);
        if cand.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&cand) {
                if let Some(heading) = raw
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(|l| l.trim_start_matches('#').trim())
                    .filter(|s| !s.is_empty())
                {
                    return Some((
                        heading.chars().take(120).collect(),
                        cand.display().to_string(),
                    ));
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
    if let Some(cwd) = task_cwd.map(str::trim).filter(|s| !s.is_empty()) {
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
        let eligible_for_journal_fallback = matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::ReadyForReview
        ) || snap.delivery_outcome
            == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
        let journal_stamp = if eligible_for_journal_fallback {
            ha_store::file_stamp(&journal_path)
        } else {
            None
        };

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

        let deliverable_content = from_report
            .or(from_compressed)
            .or(from_output)
            .or(from_model_text);
        let full_content_available = real_report_exists || deliverable_content.is_some();
        {
            let mut guard = self
                .projection_caches
                .deliverable_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if guard.len() >= 4_096 && !guard.contains_key(&snap.task_id) {
                guard.clear();
            }
            guard.insert(
                snap.task_id.clone(),
                crate::projection::DeliverableMemoEntry {
                    updated_at: snap.updated_at.clone(),
                    owner_epoch: snap.owner_epoch,
                    journal_stamp,
                    report_stamp,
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
            .read_state()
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
        let pid = project_id.trim();
        let pid = if pid.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            pid
        };
        let routing = resolve_section_routing(opts.section).expect("BOARD_SECTION_ROUTING_TABLE");
        let section_key = routing.section.as_str();
        let need_overview = routing.need_overview;
        let need_board = routing.need_board;
        let need_members = routing.need_members;
        let need_graph = routing.need_graph;
        let root_filter_str = opts
            .root_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let root_filter = root_filter_str.as_deref();
        let tasks_version = self.tasks_version();
        let unfinished = |stage: Option<TaskStage>, status: TaskStatus| {
            stage != Some(TaskStage::Closed) && !status.is_terminal()
        };

        let is_global_ceo_scope = ha_types::is_global_project(pid) && !boot_check;

        // Phase 1: Zero-clone single-lock fingerprint & idle `boot_check` short-circuit
        // strictly BEFORE running `S11BoardProjection` or scanning task journals.
        let (
            project_name,
            project_cwd,
            registered_agents,
            global_agent_live_map,
            active_set,
            mut project_hasher,
            board_hint_root_id,
            project_names_by_id,
            total_managed_projects,
        ) = {
            let st = self.read_state();
            let mut found_proj: Option<(String, String, Vec<AgentNode>)> = None;
            let mut global_live: HashMap<String, bool> = HashMap::new();
            let mut project_names_by_id: HashMap<String, String> = HashMap::new();
            project_names_by_id.insert("global".to_string(), "全局 (CEO)".to_string());
            let normalize_short_name = |raw_proj_name: &str, ws_name: &str| -> String {
                let trimmed = raw_proj_name.trim();
                let ws_trimmed = ws_name.trim();
                if trimmed.is_empty() {
                    return ws_trimmed.to_string();
                }
                if (trimmed == "新项目"
                    || trimmed.contains('…')
                    || trimmed.contains('：')
                    || trimmed.chars().count() > 24)
                    && !ws_trimmed.is_empty()
                {
                    return ws_trimmed.to_string();
                }
                trimmed
                    .strip_suffix(" 项目")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(trimmed)
                    .to_string()
            };

            for p in &st.workspaces.global_projects {
                for a in &p.agents {
                    global_live.insert(a.key.clone(), a.live);
                }
                if !ha_types::is_global_project(&p.id) && !p.id.trim().is_empty() {
                    project_names_by_id.insert(p.id.clone(), normalize_short_name(&p.name, ""));
                }
                if p.id == pid {
                    found_proj = Some((p.name.clone(), p.cwd.clone(), p.agents.clone()));
                }
            }
            let mut managed_project_count = 0usize;
            for w in &st.workspaces.workspaces {
                for p in &w.projects {
                    managed_project_count += 1;
                    project_names_by_id
                        .insert(p.id.clone(), normalize_short_name(&p.name, &w.name));
                }
                if found_proj.is_none() {
                    if let Some(p) = w.projects.iter().find(|p| p.id == pid) {
                        let cwd = if p.cwd.trim().is_empty() {
                            w.cwd.clone()
                        } else {
                            p.cwd.clone()
                        };
                        found_proj = Some((p.name.clone(), cwd, p.agents.clone()));
                    }
                }
            }
            let total_managed_projects = managed_project_count.max(1);
            let (name, cwd, agents) = found_proj.unwrap_or_else(|| {
                let fallback_name = if ha_types::is_global_project(pid) {
                    "全局 (CEO)".to_string()
                } else {
                    pid.to_string()
                };
                (fallback_name, String::new(), Vec::new())
            });

            let mut h = DefaultHasher::new();
            pid.hash(&mut h);
            is_global_ceo_scope.hash(&mut h);
            total_managed_projects.hash(&mut h);
            section_key.hash(&mut h);
            root_filter.hash(&mut h);
            opts.history_limit.hash(&mut h);
            opts.history_offset.hash(&mut h);
            opts.done_limit.hash(&mut h);
            opts.done_offset.hash(&mut h);
            opts.deliverables_limit.hash(&mut h);
            for a in &agents {
                a.key.hash(&mut h);
                a.live.hash(&mut h);
            }

            let prefix = format!("{pid}:");
            let cwd_opt = (!cwd.trim().is_empty()).then_some(cwd.as_str());
            let mut matching = st.tasks.values().filter(|snap| {
                let scope_match = is_global_ceo_scope
                    || Self::task_matches_project_in_state(
                        snap,
                        Some(pid),
                        Some(prefix.as_str()),
                        cwd_opt,
                    );
                scope_match
                    && !snap.archived
                    && !snap.is_design_member()
                    && !snap.is_memory_background()
                    && !snap.is_system_wakeup_or_diagnostic()
            });

            if boot_check {
                if !matching
                    .any(|s| unfinished(s.stage, Self::effective_task_status_in_state(&st, s)))
                {
                    return Value::Null;
                }
                (
                    name,
                    cwd,
                    agents,
                    global_live,
                    st.active.clone(),
                    h,
                    None,
                    project_names_by_id,
                    total_managed_projects,
                )
            } else {
                let mut matched_snaps: Vec<&TaskSnapshot> = matching.collect();
                matched_snaps.sort_by(|a, b| a.task_id.cmp(&b.task_id));
                let matched_ids: HashSet<&str> =
                    matched_snaps.iter().map(|s| s.task_id.as_str()).collect();
                let mut board_hint: Option<(&TaskSnapshot, bool)> = None;

                for snap in &matched_snaps {
                    snap.task_id.hash(&mut h);
                    snap.updated_at.hash(&mut h);
                    snap.closed_at.hash(&mut h);
                    std::mem::discriminant(&snap.status).hash(&mut h);
                    snap.stage.as_ref().map(std::mem::discriminant).hash(&mut h);
                    st.active.contains(&snap.task_id).hash(&mut h);
                    snap.turn_count.hash(&mut h);
                    snap.delivery_version.hash(&mut h);
                    snap.pending_approval
                        .as_ref()
                        .map(|a| (&a.approval_id, &a.reason, a.requires_human))
                        .hash(&mut h);
                    snap.pending_ask.as_ref().map(|a| &a.question).hash(&mut h);
                    snap.review_receipts.len().hash(&mut h);
                    snap.checkpoint
                        .as_ref()
                        .map(|c| c.checkpoint_id.as_str())
                        .hash(&mut h);
                    snap.progress_note.hash(&mut h);
                    snap.leader_agent_key.hash(&mut h);
                    snap.current_owner.hash(&mut h);
                    snap.depends_on.hash(&mut h);

                    if need_board && root_filter.is_none() {
                        let is_root = snap
                            .parent_task_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|p| !matched_ids.contains(p))
                            .unwrap_or(true);
                        if is_root {
                            let active = unfinished(snap.stage, snap.status);
                            let replace = match board_hint {
                                None => true,
                                Some((prev, prev_act)) => {
                                    (active, snap.updated_at.as_str())
                                        > (prev_act, prev.updated_at.as_str())
                                }
                            };
                            if replace {
                                board_hint = Some((*snap, active));
                            }
                        }
                    }
                }
                let hint_root_id = root_filter
                    .map(ToString::to_string)
                    .or_else(|| board_hint.map(|(s, _)| s.task_id.clone()));
                (
                    name,
                    cwd,
                    agents,
                    global_live,
                    st.active.clone(),
                    h,
                    hint_root_id,
                    project_names_by_id,
                    total_managed_projects,
                )
            }
        };

        let cluster_state = if !boot_check {
            let cs = self.cluster_status();
            if is_global_ceo_scope {
                cs.local_node_id.hash(&mut project_hasher);
                cs.sync_version.hash(&mut project_hasher);
                for peer in cs.peers.values() {
                    peer.node_id.hash(&mut project_hasher);
                    peer.online.hash(&mut project_hasher);
                    peer.live_tasks.hash(&mut project_hasher);
                    peer.waiting_tasks.hash(&mut project_hasher);
                    peer.open_tickets.hash(&mut project_hasher);
                }
            }
            Some(cs)
        } else {
            None
        };

        let patrol_cards = if need_overview && !boot_check {
            let filter_pid = (!is_global_ceo_scope).then_some(pid);
            let cards = self.project_patrol_jobs_for_overview(filter_pid);
            for card in &cards {
                card.get("id").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("updatedAt").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("enabled").and_then(Value::as_bool).hash(&mut project_hasher);
                card.get("lastStatus").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("lastRunAt").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("nextRunAt").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("lastChangedAt").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("lastDelta").and_then(Value::as_str).hash(&mut project_hasher);
                card.get("isLiveRunning").and_then(Value::as_bool).hash(&mut project_hasher);
                card.get("deltaLog").and_then(Value::as_array).map(|a| a.len()).hash(&mut project_hasher);
                card.get("actionItems").and_then(Value::as_array).map(|a| a.len()).hash(&mut project_hasher);
            }
            cards
        } else {
            Vec::new()
        };

        let design_sessions = if need_overview && !boot_check {
            let filter_pid = (!is_global_ceo_scope).then_some(pid);
            let sessions = self.list_design_sessions(filter_pid);
            for d in &sessions {
                d.design_id.hash(&mut project_hasher);
                d.updated_at.hash(&mut project_hasher);
                std::mem::discriminant(&d.status).hash(&mut project_hasher);
                d.status_message.hash(&mut project_hasher);
                d.active_task_id.hash(&mut project_hasher);
            }
            sessions
        } else {
            Vec::new()
        };

        if need_board && !boot_check {
            if let Some(rid) = board_hint_root_id.as_deref() {
                let board_meta = std::fs::metadata(self.swarm_board_path(rid))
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
                    .unwrap_or((0, 0));
                board_meta.hash(&mut project_hasher);
            }
        }

        let project_version = format!("{pid}:{section_key}:{:016x}", project_hasher.finish());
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
        let (board_ctx, board_req) = build_board_projection_inputs(
            self,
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
            .projected_tasks
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();

        let agent_live_map: HashMap<String, bool> = registered_agents
            .iter()
            .map(|a| (a.key.clone(), a.live))
            .collect();

        let list_filter_pid = (!is_global_ceo_scope).then_some(pid);
        let projected_tasks: Vec<ProjectedTask> = self
            .list_tasks(list_filter_pid)
            .into_iter()
            .filter(|pt| {
                !pt.snapshot.archived
                    && !pt.snapshot.is_design_member()
                    && !pt.snapshot.is_memory_background()
                    && !pt.snapshot.is_system_wakeup_or_diagnostic()
            })
            .collect();

        let entries: Vec<ProjectCenterTaskEntry> = {
            let st = self.read_state();
            projected_tasks
                .into_iter()
                .map(|pt| {
                    let fact = s11_facts_by_id.get(pt.snapshot.task_id.as_str());
                    let awaits_review = fact.is_some_and(|f| f.awaits_review);
                    let center_column = fact
                        .map(|f| match f.center_column {
                            ProjectedCenterColumnKind::Pending => ProjectCenterBoardColumn::Pending,
                            ProjectedCenterColumnKind::InProgress => {
                                ProjectCenterBoardColumn::InProgress
                            }
                            ProjectedCenterColumnKind::PendingReview => {
                                ProjectCenterBoardColumn::PendingReview
                            }
                            ProjectedCenterColumnKind::Done => ProjectCenterBoardColumn::Done,
                        })
                        .unwrap_or(ProjectCenterBoardColumn::Pending);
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
                        provider_id: pt.live_stats.provider_id,
                        model: pt.live_stats.model,
                        total_tokens: pt.live_stats.total_tokens,
                        last_step_label: pt.live_stats.last_step_label,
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
            pid.to_string(),
            project_name.clone(),
            admitted.viewer_agent_key.clone(),
            admitted.root_task_id.clone(),
            boot_check,
            admitted.history_limit,
            admitted.history_offset,
            admitted.done_limit,
            admitted.done_offset,
            admitted.deliverables_limit,
            active_set,
            agent_live_map,
            entries,
            design_sessions,
            req_goal_probe,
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
        let (overview_val, board_val, leaders) = if need_overview || need_board {
            let out = s11_project_overview().run(
                &read_ctx,
                ProjectOverviewRequest {
                    include_overview: need_overview,
                    include_board: need_board,
                },
            )
            .expect("S11ProjectOverview");
            (out.overview, out.board, out.leaders)
        } else {
            (None, None, read_ctx.indexed_topology().leaders_json.clone())
        };

        let swarm_board_val = if need_board {
            let topo = read_ctx.indexed_topology();
            let swarm_board_root_id = admitted
                .root_task_id
                .clone()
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
        resp.insert("rootTaskId".into(), json!(admitted.root_task_id));
        resp.insert("section".into(), json!(section_key));
        resp.insert("tasksVersion".into(), json!(admitted.tasks_version));
        resp.insert("projectVersion".into(), json!(project_version));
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

fn dead_upstream_dispatch_response(
    reused: bool,
    project_id: &str,
    audited_task_ids: &[String],
    dead_upstream_ids: &[String],
    projection: ha_types::DeadUpstreamAuditProjection,
    task: ProjectedTask,
) -> Value {
    json!({
        "ok": true,
        "reused": reused,
        "projectId": project_id,
        "auditedCount": audited_task_ids.len(),
        "auditedTaskIds": audited_task_ids,
        "deadUpstreamIds": dead_upstream_ids,
        "auditTaskId": projection.audit_task_id,
        "auditAgentKey": projection.audit_agent_key,
        "auditOwnerLabel": projection.audit_owner_label,
        "phase": projection.phase,
        "phaseLabel": projection.phase_label,
        "badgeCls": projection.badge_cls,
        "ctaLabel": projection.cta_label,
        "step1Cls": projection.step1_cls,
        "step2Cls": projection.step2_cls,
        "isLive": projection.is_live,
        "deadUpstreamAudit": &projection,
        "task": task,
    })
}

impl KernelRuntime {
    /// Dispatches or reuses a dedicated read-only Auditor task (`S4_DEAD_UPSTREAM_AUDIT_DISPATCH`)
    /// inspecting dead-upstream blocked nodes in `project_id`.
    pub fn dispatch_dead_upstream_audit(
        self: &Arc<Self>,
        project_id: &str,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, ha_types::KernelError> {
        let pid = ha_types::canonical_project_id(project_id).trim().to_string();
        let plan = crate::subjects::s4_execution::admit_dead_upstream_audit_dispatch(
            self,
            &pid,
            task_ids,
            focus,
        )?;
        match plan {
            ha_types::AdmittedDeadUpstreamAuditDispatch::ReuseExisting(plan) => {
                let existing_proj = self
                    .get_task(&plan.existing_task_id)
                    .ok_or_else(|| {
                        ha_types::KernelError::UnknownTask(plan.existing_task_id.clone())
                    })?;
                Ok(dead_upstream_dispatch_response(
                    true,
                    &pid,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    plan.projection,
                    existing_proj,
                ))
            }
            ha_types::AdmittedDeadUpstreamAuditDispatch::SpawnAudit(plan) => {
                let cwd = self.find_project_cwd(&plan.project_id);
                let created = self.spawn_deep_audit_task(
                    Some(Self::new_audit_task_id()),
                    plan.title,
                    plan.directive,
                    Some(plan.project_id.clone()),
                    None,
                    cwd,
                    plan.auditor_key,
                    Some(plan.dispatch_purpose),
                )?;
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "projectId": plan.project_id,
                        "deadUpstreamAuditTaskId": created.snapshot.task_id,
                    }),
                );
                let projection = crate::subjects::s11_projection::project_single_dead_upstream_audit(
                    self,
                    &created.snapshot,
                    &plan.audited_task_ids,
                )?;
                Ok(dead_upstream_dispatch_response(
                    false,
                    &plan.project_id,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    projection,
                    created,
                ))
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn boot_graph_keeps_live_branches_and_blockers_in_small_window() {
    use ha_operators::context_op::budget::{Action, Budget, Stage};
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let dir = Root(std::env::temp_dir().join(format!("ha-boot-history-{}", uuid::Uuid::new_v4())));
    let rt = KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace("history", dir.0.to_str().unwrap());
    let pid = &ws.projects[0].id;
    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Long-running root".into(),
                directive: "business input".into(),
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
        let mut sibling = root.clone();
        sibling.task_id = "second-root".into();
        st.tasks.insert(sibling.task_id.clone(), sibling);
        let mut child = root.clone();
        child.parent_task_id = Some(root.task_id.clone());
        child.status = TaskStatus::Succeeded;
        child.stage = Some(TaskStage::Closed);
        for i in 0..160 {
            child.task_id = format!("finished-{i}");
            st.tasks.insert(child.task_id.clone(), child.clone());
        }
        child.task_id = "failed-upstream".into();
        child.status = TaskStatus::Failed;
        st.tasks.insert(child.task_id.clone(), child.clone());
        child.task_id = "blocked".into();
        child.stage = Some(TaskStage::Executing);
        child.status = TaskStatus::Waiting;
        child.depends_on = vec!["failed-upstream".into()];
        st.tasks.insert(child.task_id.clone(), child);
    }
    let inputs = rt.boot_graph_inputs();
    let facts = &inputs[0].1;
    let budget = Budget::for_window(16_384, 0, &[]);
    let cost = budget.tokens(&crate::boot_graph::boot_messages(facts));
    assert_eq!(
        budget.decide(Stage::Auxiliary, cost),
        Action::Send,
        "{cost} tokens"
    );
    assert_eq!(facts["graphs"].as_array().unwrap().len(), 2);
    assert!(!facts.to_string().contains("finished-"));
    assert!(facts.to_string().contains("failed-upstream"));
    let blocked = facts["graphs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["nodes"].as_array().unwrap())
        .find(|n| n["taskId"] == "blocked")
        .unwrap();
    assert_eq!(blocked["deadProducer"], true);
}
