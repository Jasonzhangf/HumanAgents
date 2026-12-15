//! Authoritative Project Center projection builder (`GET /api/projects/{project_id}/center`
//! and `GET /api/query/project/center`).
//!
//! All discrete column, dual member status, goal stage, and needs-attention decisions delegate
//! strictly to `ha_operators::project_center_op` (`appsdk_table_engine::find_rule`) and
//! `ha_operators::dag_sched_op`. Zero fabricated `needsAttention`, zero percentage guesses.

use super::*;
use ha_operators::dag_sched_op::{
    evaluate_dependency_wait_edge_in_scope, resolve_dependency_recovery_owner, DependencyReadiness,
    DependencyWaitReason,
};
use ha_operators::project_center_op::{
    evaluate_member_business_status, evaluate_member_runtime_status,
    evaluate_project_center_board_column, evaluate_project_goal_stage,
    evaluate_task_needs_attention, task_awaits_review, task_has_ever_run,
    MemberBusinessStatus, MemberBusinessStatusFacts, MemberRuntimeStatus, MemberRuntimeStatusFacts,
    ProjectCenterBoardColumn, ProjectCenterBoardColumnFacts, ProjectGoalStageFacts,
    TaskNeedsAttentionFacts, TaskNeedsAttentionKind,
};
use ha_types::{ApprovalKind, DesignSessionStatus, SubagentRole};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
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

fn role_label_for_task(snap: &TaskSnapshot) -> &'static str {
    match snap.subagent_role {
        Some(SubagentRole::Worker) => "worker",
        Some(SubagentRole::Planner) => "planner",
        Some(SubagentRole::Reviewer) => "reviewer",
        Some(SubagentRole::Auditor) => "auditor",
        None => {
            let key = snap
                .current_owner
                .as_deref()
                .or(snap.agent_key.as_deref())
                .unwrap_or("");
            match ConsoleAgentRole::from_agent_key(key) {
                ConsoleAgentRole::Ceo => "ceo",
                ConsoleAgentRole::Explicit => "explicit",
                ConsoleAgentRole::Implicit => "implicit",
                ConsoleAgentRole::Patrol => "patrol",
                ConsoleAgentRole::Memory => "memory",
                ConsoleAgentRole::Auditor => "auditor",
            }
        }
    }
}

fn wait_reason_label_zh(reason: DependencyWaitReason) -> Option<&'static str> {
    match reason {
        DependencyWaitReason::None => None,
        DependencyWaitReason::AwaitingUpstreamSubmission => Some("等待前置任务提交结果"),
        DependencyWaitReason::AwaitingManagerAcceptance => Some("等待前置任务通过验收"),
        DependencyWaitReason::AwaitingVerifiedClosure => Some("等待前置任务完成独立审查并结案"),
        DependencyWaitReason::UpstreamFailedOrStopped => Some("前置任务已失败或停止，需恢复处理"),
        DependencyWaitReason::UpstreamTerminalWithoutProducer => {
            Some("前置任务已结束但无有效产出（无存活生产者）")
        }
    }
}

fn current_progress_for_task(pt: &ProjectedTask) -> String {
    let s = &pt.snapshot;
    if let Some(step) = s
        .plan_steps
        .iter()
        .find(|st| st.status == ha_types::PlanStepStatus::InProgress)
    {
        if !step.title.trim().is_empty() {
            return step.title.trim().to_string();
        }
    }
    if let Some(note) = s.progress_note.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        return note.to_string();
    }
    if let Some(lbl) = pt
        .live_stats
        .last_step_label
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return lbl.to_string();
    }
    if let Some(ckpt) = s.checkpoint.as_ref() {
        let sum = ckpt.summary.trim();
        if !sum.is_empty() {
            return sum.chars().take(140).collect();
        }
    }
    pt.semantic_stage.clone()
}

fn latest_report_path_for_task(
    snap: &TaskSnapshot,
    children_by_parent: &HashMap<&str, Vec<&str>>,
    by_id: &HashMap<&str, &ProjectedTask>,
) -> Option<String> {
    if let Some(rp) = snap
        .review_receipts
        .iter()
        .rev()
        .find_map(|r| r.report_path.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    {
        return Some(rp.to_string());
    }
    if let Some(kids) = children_by_parent.get(snap.task_id.as_str()) {
        for kid_id in kids {
            if let Some(kid) = by_id.get(*kid_id) {
                if let Some(rp) = kid
                    .snapshot
                    .review_receipts
                    .iter()
                    .rev()
                    .find_map(|r| r.report_path.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                {
                    return Some(rp.to_string());
                }
            }
        }
    }
    None
}

fn build_activity_feed(snap: &TaskSnapshot) -> Vec<Value> {
    let mut feed: Vec<Value> = Vec::new();
    if !snap.created_at.trim().is_empty() {
        feed.push(json!({
            "ts": snap.created_at,
            "kind": "created",
            "label": "任务创建",
            "summary": snap.title,
        }));
    }
    for ckpt in snap.checkpoints.iter().rev().take(5).rev() {
        feed.push(json!({
            "ts": ckpt.created_at,
            "kind": "checkpoint",
            "label": if ckpt.outcome == "succeeded" { "阶段提交" } else { "阶段记录" },
            "summary": ckpt.summary.chars().take(180).collect::<String>(),
        }));
    }
    if snap.checkpoints.is_empty() {
        if let Some(ckpt) = snap.checkpoint.as_ref() {
            feed.push(json!({
                "ts": ckpt.created_at,
                "kind": "checkpoint",
                "label": if ckpt.outcome == "succeeded" { "阶段提交" } else { "阶段记录" },
                "summary": ckpt.summary.chars().take(180).collect::<String>(),
            }));
        }
    }
    for rec in snap.review_receipts.iter().rev().take(3).rev() {
        feed.push(json!({
            "ts": rec.issued_at,
            "kind": "review",
            "label": if rec.verdict == "ok" { "审查通过" } else { "审查打回" },
            "summary": rec.summary.chars().take(180).collect::<String>(),
        }));
    }
    if let Some(note) = snap
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        feed.push(json!({
            "ts": snap.updated_at,
            "kind": "progress",
            "label": "最新进展",
            "summary": note.chars().take(180).collect::<String>(),
        }));
    }
    if feed.len() > 10 {
        feed = feed.split_off(feed.len() - 10);
    }
    feed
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
                        // AppSDK v1 `.appsdk/requirements.json` schema (`changes[].result` with `status == "active"`)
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

struct ComputedTaskFacts {
    board_col: ProjectCenterBoardColumn,
    business_status: MemberBusinessStatus,
    runtime_status: MemberRuntimeStatus,
    waiting_reason: Option<String>,
    dead_producer: bool,
    recovery_owner: Option<String>,
    report_path: Option<String>,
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
        let report_stamp = real_report_file.as_ref().and_then(|p| ha_store::file_stamp(p));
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
                .replay(&journal_path)
                .into_iter()
                .rev()
                .filter(|e| e.kind == "model.text")
                .find_map(|e| {
                    e.data
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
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
        let pid = project_id.trim();
        let pid = if pid.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            pid
        };
        let root_filter = opts.root_task_id.map(str::trim).filter(|s| !s.is_empty());
        let viewer_agent_key = opts.viewer_agent_key;
        let section_key = opts
            .section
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
        let need_overview = matches!(section_key, "all" | "overview");
        let need_board = matches!(section_key, "all" | "board");
        let need_members = matches!(section_key, "all" | "members");
        let need_graph = matches!(section_key, "all" | "graph");
        let tasks_version = self.tasks_version();

        let (project_name, project_cwd, registered_agents, active_set, mut project_hasher, board_hint_root_id) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut found_proj: Option<(String, String, Vec<AgentNode>)> = None;
            for p in &st.workspaces.global_projects {
                if p.id == pid {
                    found_proj = Some((p.name.clone(), p.cwd.clone(), p.agents.clone()));
                    break;
                }
            }
            if found_proj.is_none() {
                for w in &st.workspaces.workspaces {
                    if let Some(p) = w.projects.iter().find(|p| p.id == pid) {
                        let cwd = if p.cwd.trim().is_empty() {
                            w.cwd.clone()
                        } else {
                            p.cwd.clone()
                        };
                        found_proj = Some((p.name.clone(), cwd, p.agents.clone()));
                        break;
                    }
                }
            }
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
            let mut matched_snaps: Vec<&TaskSnapshot> = st
                .tasks
                .values()
                .filter(|snap| {
                    Self::task_matches_project_in_state(snap, Some(pid), Some(prefix.as_str()), cwd_opt)
                        && !snap.archived
                        && !snap.is_design_member()
                        && !snap.is_memory_background()
                        && !snap.is_system_wakeup_or_diagnostic()
                })
                .collect();
            matched_snaps.sort_by(|a, b| a.task_id.cmp(&b.task_id));

            let matched_ids: HashSet<&str> = matched_snaps
                .iter()
                .map(|s| s.task_id.as_str())
                .collect();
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
                        let active =
                            snap.stage != Some(TaskStage::Closed) && !snap.status.is_terminal();
                        let replace = match board_hint {
                            None => true,
                            Some((prev, prev_act)) => {
                                (active, snap.updated_at.as_str()) > (prev_act, prev.updated_at.as_str())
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

            (name, cwd, agents, st.active.clone(), h, hint_root_id)
        };

        let design_sessions = if need_overview {
            let sessions = self.list_design_sessions(Some(pid));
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

        if need_board {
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
        if opts.history_offset == 0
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

        let agent_live_map: HashMap<String, bool> = registered_agents
            .iter()
            .map(|a| (a.key.clone(), a.live))
            .collect();

        let all_tasks: Vec<ProjectedTask> = self
            .list_tasks(Some(pid))
            .into_iter()
            .filter(|pt| {
                !pt.snapshot.archived
                    && !pt.snapshot.is_design_member()
                    && !pt.snapshot.is_memory_background()
                    && !pt.snapshot.is_system_wakeup_or_diagnostic()
            })
            .collect();

        let by_id: HashMap<&str, &ProjectedTask> = all_tasks
            .iter()
            .map(|pt| (pt.snapshot.task_id.as_str(), pt))
            .collect();
        let snaps_by_id: HashMap<String, TaskSnapshot> = all_tasks
            .iter()
            .map(|pt| (pt.snapshot.task_id.clone(), pt.snapshot.clone()))
            .collect();

        let mut children_by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut dependents_by_dep: HashMap<&str, Vec<String>> = HashMap::new();
        for pt in &all_tasks {
            let tid = pt.snapshot.task_id.as_str();
            if let Some(parent_id) = pt
                .snapshot
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                children_by_parent.entry(parent_id).or_default().push(tid);
            }
            for dep in &pt.snapshot.depends_on {
                dependents_by_dep
                    .entry(dep.as_str())
                    .or_default()
                    .push(tid.to_string());
            }
        }

        // Precompute table-driven facts for every task in the project.
        let mut computed: HashMap<&str, ComputedTaskFacts> = HashMap::new();
        let mut dep_edges_meta: HashMap<(&str, &str), (bool, Option<String>)> = HashMap::new();

        for pt in &all_tasks {
            let s = &pt.snapshot;
            let tid = s.task_id.as_str();
            let kids = children_by_parent.get(tid);
            let has_live_reviewer_child = kids.is_some_and(|list| {
                list.iter().any(|kid_id| {
                    by_id.get(*kid_id).is_some_and(|kid| {
                        kid.snapshot.subagent_role == Some(SubagentRole::Reviewer)
                            && kid.snapshot.stage != Some(TaskStage::Closed)
                            && !kid.snapshot.status.is_terminal()
                    })
                })
            });
            let has_live_non_reviewer_child = kids.is_some_and(|list| {
                list.iter().any(|kid_id| {
                    by_id.get(*kid_id).is_some_and(|kid| {
                        kid.snapshot.subagent_role != Some(SubagentRole::Reviewer)
                            && kid.snapshot.stage != Some(TaskStage::Closed)
                            && !kid.snapshot.status.is_terminal()
                    })
                })
            });

            let downstream_awaits_upstream = s.stage != Some(TaskStage::Closed)
                && (!s.status.is_terminal()
                    || (s.status == TaskStatus::Failed
                        && s.error.as_ref().is_some_and(|e| {
                            matches!(
                                e.code.as_str(),
                                "upstream_dependency_unrecoverable_no_producer"
                                    | "upstream_dependency_failed"
                            )
                        })));
            let mut has_unsatisfied_dep = has_live_non_reviewer_child;
            let mut waiting_reason: Option<String> = None;
            let mut dead_producer = false;
            let mut recovery_owner: Option<String> = None;

            for dep_id in &s.depends_on {
                let req = s
                    .dependency_requirements
                    .get(dep_id)
                    .copied()
                    .unwrap_or_default();
                let dep_snap = snaps_by_id.get(dep_id);
                let plan = evaluate_dependency_wait_edge_in_scope(dep_snap, req, &snaps_by_id);
                match plan {
                    Ok(p) => {
                        let sat = p.readiness == DependencyReadiness::Satisfied;
                        let reason_str = wait_reason_label_zh(p.wait_reason).map(ToString::to_string);
                        dep_edges_meta.insert((dep_id.as_str(), tid), (sat, reason_str.clone()));
                        if downstream_awaits_upstream {
                            if !sat {
                                has_unsatisfied_dep = true;
                                if waiting_reason.is_none() {
                                    waiting_reason = reason_str;
                                }
                            }
                            if p.requires_explicit_failure_recovery {
                                dead_producer = true;
                                if recovery_owner.is_none() {
                                    if let Ok((_, owner)) =
                                        resolve_dependency_recovery_owner(dep_snap, s)
                                    {
                                        recovery_owner = Some(owner);
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let msg = format!("依赖状态异常：{err}");
                        dep_edges_meta.insert((dep_id.as_str(), tid), (false, Some(msg.clone())));
                        if downstream_awaits_upstream {
                            has_unsatisfied_dep = true;
                            dead_producer = true;
                            if waiting_reason.is_none() {
                                waiting_reason = Some(msg);
                            }
                        }
                    }
                }
            }

            if waiting_reason.is_none() && s.status == TaskStatus::Waiting {
                if has_live_reviewer_child {
                    waiting_reason = Some("等待独立审查结果".to_string());
                } else if has_live_non_reviewer_child {
                    waiting_reason = Some("等待子任务交付结果".to_string());
                } else if let Some(ref ap) = s.pending_approval {
                    waiting_reason = Some(ap.reason.clone());
                }
            } else if waiting_reason.is_none() && s.status == TaskStatus::Blocked {
                waiting_reason = s
                    .pending_approval
                    .as_ref()
                    .map(|a| a.reason.clone())
                    .or_else(|| s.error.as_ref().map(|e| e.message.clone()));
            }

            let is_closed = s.stage == Some(TaskStage::Closed);
            let awaits_review = task_awaits_review(s, has_live_reviewer_child);
            let board_col = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                is_closed,
                status: s.status,
                awaits_review,
            })
            .expect("PROJECT_CENTER_BOARD_COLUMN_TABLE covers every task state");
            let business_status = evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: true,
                is_closed,
                status: s.status,
                has_unsatisfied_dependency: has_unsatisfied_dep,
                awaits_review,
                has_error: s.error.is_some(),
            })
            .expect("MEMBER_BUSINESS_STATUS_TABLE covers every task state");

            let owner_key = s
                .current_owner
                .as_deref()
                .or(s.agent_key.as_deref())
                .unwrap_or("");
            let agent_offline = agent_live_map
                .get(owner_key)
                .copied()
                .map(|live| !live)
                .unwrap_or(false);
            let runtime_status = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                agent_offline,
                in_active_pool: active_set.contains(tid),
                has_ever_run: task_has_ever_run(s),
            })
            .expect("MEMBER_RUNTIME_STATUS_TABLE covers every runtime state");
            let report_path = latest_report_path_for_task(s, &children_by_parent, &by_id);

            computed.insert(
                tid,
                ComputedTaskFacts {
                    board_col,
                    business_status,
                    runtime_status,
                    waiting_reason,
                    dead_producer,
                    recovery_owner,
                    report_path,
                },
            );
        }

        // Helper: resolve actual execution leader for a root task.
        let default_explicit = if ha_types::is_global_project(pid) {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            ha_types::default_explicit_agent_for_project(pid)
        };
        let default_implicit = if ha_types::is_global_project(pid) {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            ha_types::default_implicit_agent_for_project(pid)
        };

        let resolve_leader_for_root = |root: &ProjectedTask| -> String {
            if let Some(explicit_leader) = root
                .snapshot
                .leader_agent_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return explicit_leader.to_string();
            }
            let root_owner = root
                .snapshot
                .current_owner
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "user")
                .or_else(|| {
                    root.snapshot
                        .agent_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "user")
                })
                .unwrap_or(&default_explicit);
            let root_role = ConsoleAgentRole::from_agent_key(root_owner);
            if matches!(root_role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo) {
                if let Some(kids) = children_by_parent.get(root.snapshot.task_id.as_str()) {
                    for kid_id in kids {
                        if let Some(kid) = by_id.get(*kid_id) {
                            let kid_key = kid
                                .snapshot
                                .agent_key
                                .as_deref()
                                .or(kid.snapshot.current_owner.as_deref())
                                .unwrap_or("");
                            if ConsoleAgentRole::from_agent_key(kid_key)
                                == ConsoleAgentRole::Implicit
                            {
                                return kid_key.to_string();
                            }
                        }
                    }
                }
            }
            root_owner.to_string()
        };

        let collect_subtree_ids = |start_id: &str| -> Vec<String> {
            let mut visited: HashSet<String> = HashSet::new();
            let mut order: Vec<String> = Vec::new();
            let mut q: VecDeque<String> = VecDeque::new();
            if by_id.contains_key(start_id) {
                visited.insert(start_id.to_string());
                q.push_back(start_id.to_string());
            }
            while let Some(cur) = q.pop_front() {
                if let Some(kids) = children_by_parent.get(cur.as_str()) {
                    for &kid in kids {
                        if visited.insert(kid.to_string()) {
                            q.push_back(kid.to_string());
                        }
                    }
                }
                order.push(cur);
            }
            order
        };

        let is_node_active = |pt: &ProjectedTask| -> bool {
            pt.snapshot.stage != Some(TaskStage::Closed) && !pt.snapshot.status.is_terminal()
        };
        let is_root_active = |root: &ProjectedTask| -> bool {
            collect_subtree_ids(&root.snapshot.task_id)
                .into_iter()
                .any(|nid| by_id.get(nid.as_str()).is_some_and(|n| is_node_active(n)))
        };

        // Identify root tasks in this project.
        let mut root_tasks: Vec<&ProjectedTask> = all_tasks
            .iter()
            .filter(|pt| {
                pt.snapshot
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|p| !by_id.contains_key(p))
                    .unwrap_or(true)
            })
            .collect();
        root_tasks.sort_by(|a, b| {
            let a_active = is_root_active(a);
            let b_active = is_root_active(b);
            b_active
                .cmp(&a_active)
                .then_with(|| b.snapshot.updated_at.cmp(&a.snapshot.updated_at))
                .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
        });
        let active_roots: Vec<&ProjectedTask> = root_tasks
            .iter()
            .copied()
            .filter(|r| is_root_active(r))
            .collect();
        let historical_roots: Vec<&ProjectedTask> = root_tasks
            .iter()
            .copied()
            .filter(|r| !is_root_active(r))
            .collect();

        // -------------------------------------------------------------------
        // Section 1: Overview
        // -------------------------------------------------------------------
        let overview_val: Option<Value> = if need_overview {
            let mut needs_attention: Vec<Value> = Vec::new();
            for pt in &all_tasks {
                let s = &pt.snapshot;
                let is_eligible_wait_state =
                    matches!(s.status, TaskStatus::Waiting | TaskStatus::Blocked)
                        && s.stage != Some(TaskStage::Closed);
                let is_mem = s
                    .agent_key
                    .as_deref()
                    .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Memory)
                    .unwrap_or(false)
                    || s.dispatch_purpose.as_ref().is_some_and(|dp| {
                        ha_operators::fsm::lookup_dispatch_purpose_policy(dp.kind).is_memory_background
                    });
                let is_internal_non_human_role = is_mem
                    || matches!(
                        s.subagent_role,
                        Some(SubagentRole::Reviewer | SubagentRole::Auditor)
                    );
                let has_explicit_human_approval = s
                    .pending_approval
                    .as_ref()
                    .is_some_and(|ap| ap.requires_human);
                let is_feedback_ask_user = s.pending_ask.is_some()
                    || s.pending_approval
                        .as_ref()
                        .is_some_and(|ap| ap.kind == ApprovalKind::Feedback);

                let kind = evaluate_task_needs_attention(TaskNeedsAttentionFacts {
                    is_eligible_wait_state,
                    is_internal_non_human_role,
                    has_explicit_human_approval,
                    is_feedback_ask_user,
                })
                .expect("NEEDS_ATTENTION_ADMISSION_TABLE covers every combination");

                match kind {
                    TaskNeedsAttentionKind::None => {}
                    TaskNeedsAttentionKind::AskUser => {
                        let initiator = s
                            .pending_approval
                            .as_ref()
                            .map(|a| a.origin_initiator.clone())
                            .or_else(|| s.agent_key.clone())
                            .unwrap_or_else(|| default_explicit.clone());
                        let question = s
                            .pending_ask
                            .as_ref()
                            .map(|a| a.question.clone())
                            .or_else(|| s.pending_approval.as_ref().map(|a| a.reason.clone()))
                            .unwrap_or_default();
                        needs_attention.push(json!({
                            "kind": "ask_user",
                            "id": s.task_id,
                            "title": s.title,
                            "question": question,
                            "sourceTaskId": s.task_id,
                            "initiator": initiator,
                            "targetRoute": {
                                "view": "session",
                                "panel": Value::Null,
                                "agentKey": initiator,
                                "taskId": s.task_id,
                                "designId": Value::Null,
                            }
                        }));
                    }
                    TaskNeedsAttentionKind::Approval => {
                        if let Some(ap) = s.pending_approval.as_ref() {
                            needs_attention.push(json!({
                                "kind": "approval",
                                "id": ap.approval_id,
                                "title": s.title,
                                "question": ap.reason,
                                "sourceTaskId": s.task_id,
                                "initiator": ap.origin_initiator,
                                "targetRoute": {
                                    "view": "approvals",
                                    "panel": Value::Null,
                                    "agentKey": ap.origin_initiator,
                                    "taskId": s.task_id,
                                    "designId": Value::Null,
                                }
                            }));
                        }
                    }
                }
            }

            // Design sessions explicitly paused for human input.
            for d in &design_sessions {
                if d.status == DesignSessionStatus::PausedForHuman {
                    needs_attention.push(json!({
                        "kind": "design_paused_for_human",
                        "id": d.design_id,
                        "title": d.title,
                        "question": d
                            .status_message
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Design 方案等待你介入或确认"),
                        "sourceTaskId": d.active_task_id,
                        "initiator": default_explicit,
                        "targetRoute": {
                            "view": "design",
                            "panel": "design",
                            "agentKey": default_explicit,
                            "taskId": d.active_task_id,
                            "designId": d.design_id,
                        }
                    }));
                }
            }

            let mut kpi_in_progress = 0usize;
            let mut kpi_pending_review = 0usize;
            let mut kpi_waiting = 0usize;
            let mut kpi_done = 0usize;
            for pt in &all_tasks {
                match computed[pt.snapshot.task_id.as_str()].board_col {
                    ProjectCenterBoardColumn::InProgress => kpi_in_progress += 1,
                    ProjectCenterBoardColumn::PendingReview => kpi_pending_review += 1,
                    ProjectCenterBoardColumn::Pending => kpi_waiting += 1,
                    ProjectCenterBoardColumn::Done => kpi_done += 1,
                }
            }
            let kpi_needs_attention = needs_attention.len();

            let goal_stage = evaluate_project_goal_stage(ProjectGoalStageFacts {
                has_needs_attention: kpi_needs_attention > 0,
                has_in_progress: kpi_in_progress > 0,
                has_pending_review: kpi_pending_review > 0,
                has_waiting: kpi_waiting > 0,
                has_done: kpi_done > 0,
            })
            .expect("PROJECT_GOAL_STAGE_TABLE covers every combination");

            let (goal_title, goal_source, requirements_path) =
                if let Some((req_title, req_path)) =
                    probe_project_requirements_goal(Some(&project_cwd))
                {
                    (req_title, "requirements_file", Some(req_path))
                } else if let Some(active_root) = active_roots.first() {
                    (active_root.snapshot.title.clone(), "active_root_task", None)
                } else {
                    (project_name.clone(), "project_workspace", None)
                };

            let mut executing_now: Vec<Value> = all_tasks
                .iter()
                .filter(|pt| {
                    computed[pt.snapshot.task_id.as_str()].board_col
                        == ProjectCenterBoardColumn::InProgress
                })
                .map(|pt| {
                    let owner = pt
                        .snapshot
                        .current_owner
                        .as_deref()
                        .or(pt.snapshot.agent_key.as_deref())
                        .unwrap_or(&default_implicit);
                    json!({
                        "taskId": pt.snapshot.task_id,
                        "title": pt.snapshot.title,
                        "owner": owner,
                        "ownerRole": role_label_for_task(&pt.snapshot),
                        "currentStep": current_progress_for_task(pt),
                        "updatedAt": pt.snapshot.updated_at,
                    })
                })
                .collect();
            executing_now.sort_by(|a, b| {
                b["updatedAt"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(a["updatedAt"].as_str().unwrap_or(""))
            });

            let build_goal_card = |root: &ProjectedTask, is_active: bool| -> Value {
                let subtree_ids = collect_subtree_ids(&root.snapshot.task_id);
                let total_nodes = subtree_ids.len();
                let mut done_nodes = 0usize;
                let mut in_prog = 0usize;
                let mut pend_rev = 0usize;
                let mut wait_cnt = 0usize;
                let mut live_summary: Option<String> = None;
                for nid in &subtree_ids {
                    if let (Some(node), Some(cf)) =
                        (by_id.get(nid.as_str()), computed.get(nid.as_str()))
                    {
                        match cf.board_col {
                            ProjectCenterBoardColumn::InProgress => {
                                in_prog += 1;
                                if live_summary.is_none() {
                                    live_summary = Some(current_progress_for_task(node));
                                }
                            }
                            ProjectCenterBoardColumn::PendingReview => pend_rev += 1,
                            ProjectCenterBoardColumn::Pending => wait_cnt += 1,
                            ProjectCenterBoardColumn::Done => {
                                if node.snapshot.status == TaskStatus::Succeeded {
                                    done_nodes += 1;
                                }
                            }
                        }
                    }
                }
                let current_summary =
                    live_summary.unwrap_or_else(|| current_progress_for_task(root));
                json!({
                    "rootTaskId": root.snapshot.task_id,
                    "title": root.snapshot.title,
                    "leader": resolve_leader_for_root(root),
                    "isActive": is_active,
                    "status": root.snapshot.status,
                    "doneNodes": done_nodes,
                    "totalNodes": total_nodes,
                    "currentSummary": current_summary,
                    "inProgressCount": in_prog,
                    "pendingReviewCount": pend_rev,
                    "waitingCount": wait_cnt,
                    "completedAt": (!is_active).then(|| root.snapshot.closed_at.as_deref().unwrap_or(&root.snapshot.updated_at)),
                    "availableOperations": root.available_operations,
                })
            };

            let work_goals: Vec<Value> = active_roots
                .iter()
                .take(12)
                .map(|root| build_goal_card(root, true))
                .collect();
            let history_limit = opts.history_limit.unwrap_or(12).min(200);
            let history_offset = opts.history_offset;
            let historical_total = historical_roots.len();
            let historical_goals: Vec<Value> = historical_roots
                .iter()
                .skip(history_offset)
                .take(history_limit)
                .map(|root| build_goal_card(root, false))
                .collect();
            let historical_has_more =
                history_offset.saturating_add(historical_goals.len()) < historical_total;

            let mut deliverable_candidates: Vec<&ProjectedTask> = all_tasks
                .iter()
                .filter(|pt| {
                    pt.snapshot.status == TaskStatus::Succeeded
                        || pt.snapshot.delivery_outcome
                            == Some(ha_types::DeliveryOutcome::VerifiedDelivered)
                })
                .collect();
            deliverable_candidates.sort_by(|a, b| {
                let a_ver = a.snapshot.delivery_outcome
                    == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
                let b_ver = b.snapshot.delivery_outcome
                    == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
                let a_ts = a
                    .snapshot
                    .closed_at
                    .as_deref()
                    .unwrap_or(&a.snapshot.updated_at);
                let b_ts = b
                    .snapshot
                    .closed_at
                    .as_deref()
                    .unwrap_or(&b.snapshot.updated_at);
                b_ver
                    .cmp(&a_ver)
                    .then_with(|| b_ts.cmp(a_ts))
                    .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
            });
            let deliverables_total = deliverable_candidates.len();
            let deliverables_limit = opts.deliverables_limit.unwrap_or(12).min(100);
            let recent_deliverables: Vec<Value> = deliverable_candidates
                .into_iter()
                .take(deliverables_limit)
                .map(|pt| {
                    let s = &pt.snapshot;
                    let cf = &computed[s.task_id.as_str()];
                    let (deliverable_content, full_content_available) =
                        self.resolve_deliverable_content_and_availability(
                            s,
                            cf.report_path.as_deref(),
                            &project_cwd,
                        );
                    let summary = s
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .or_else(|| {
                            deliverable_content
                                .as_deref()
                                .map(|v| v.chars().take(240).collect())
                        })
                        .unwrap_or_else(|| s.title.clone());
                    json!({
                        "taskId": s.task_id,
                        "title": s.title,
                        "deliveryOutcome": s.delivery_outcome,
                        "reportPath": cf.report_path,
                        "summary": summary,
                        "deliverableContent": deliverable_content,
                        "completedAt": s.closed_at.as_deref().unwrap_or(&s.updated_at),
                        "fullContentAvailable": full_content_available,
                    })
                })
                .collect();

            Some(json!({
                "goal": {
                    "title": goal_title,
                    "currentStage": goal_stage,
                    "source": goal_source,
                    "requirementsPath": requirements_path,
                },
                "kpis": {
                    "inProgress": kpi_in_progress,
                    "pendingReview": kpi_pending_review,
                    "waiting": kpi_waiting,
                    "needsAttention": kpi_needs_attention,
                },
                "executingNow": executing_now,
                "workGoals": work_goals,
                "historicalGoals": historical_goals,
                "historicalGoalsTotal": historical_total,
                "historicalGoalsHasMore": historical_has_more,
                "needsAttention": needs_attention,
                "recentDeliverables": recent_deliverables,
                "recentDeliverablesTotal": deliverables_total,
            }))
        } else {
            None
        };

        // -------------------------------------------------------------------
        // Section 2: Scoped Board (+ shared scope for Graph)
        // -------------------------------------------------------------------
        let (scoped_ids, scoped_tasks): (HashSet<String>, Vec<&ProjectedTask>) =
            if need_board || need_graph {
                let ids: HashSet<String> = if let Some(rid) = root_filter {
                    collect_subtree_ids(rid).into_iter().collect()
                } else {
                    all_tasks
                        .iter()
                        .map(|pt| pt.snapshot.task_id.clone())
                        .collect()
                };
                let tasks: Vec<&ProjectedTask> = all_tasks
                    .iter()
                    .filter(|pt| ids.contains(pt.snapshot.task_id.as_str()))
                    .collect();
                (ids, tasks)
            } else {
                (HashSet::new(), Vec::new())
            };

        let (board_val, swarm_board_val): (Option<Value>, Option<Value>) = if need_board {
            let (board_scope, board_goal_title, board_leader) = if let Some(rid) = root_filter {
                if let Some(root) = by_id.get(rid) {
                    (
                        "task",
                        Some(root.snapshot.title.clone()),
                        resolve_leader_for_root(root),
                    )
                } else {
                    (
                        "task",
                        None,
                        active_roots
                            .first()
                            .map(|r| resolve_leader_for_root(r))
                            .unwrap_or_else(|| default_explicit.clone()),
                    )
                }
            } else {
                (
                    "project",
                    None,
                    active_roots
                        .first()
                        .map(|r| resolve_leader_for_root(r))
                        .unwrap_or_else(|| default_explicit.clone()),
                )
            };

            let viewer = viewer_agent_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_explicit);

            let build_board_item = |pt: &ProjectedTask,
                                    terminal_outcome: Option<&'static str>,
                                    terminal_status_label: Option<&'static str>|
             -> Value {
                let s = &pt.snapshot;
                let cf = &computed[s.task_id.as_str()];
                let owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&default_implicit);
                let issuer = s
                    .creator_id
                    .as_deref()
                    .or(s.manager_id.as_deref())
                    .unwrap_or("user");
                let dependents = dependents_by_dep
                    .get(s.task_id.as_str())
                    .cloned()
                    .unwrap_or_default();
                let (deliverable_content, full_content_available) =
                    self.resolve_deliverable_content_and_availability(
                        s,
                        cf.report_path.as_deref(),
                        &project_cwd,
                    );
                let deliverable_summary = s
                    .checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .or_else(|| deliverable_content.clone());
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "owner": owner,
                    "issuer": issuer,
                    "role": role_label_for_task(s),
                    "status": s.status,
                    "boardLane": cf.board_col.as_str(),
                    "terminalOutcome": terminal_outcome,
                    "terminalStatusLabel": terminal_status_label,
                    "businessStatus": cf.business_status,
                    "runtimeStatus": cf.runtime_status,
                    "waitingReason": cf.waiting_reason,
                    "deadProducer": cf.dead_producer,
                    "recoveryOwner": cf.recovery_owner,
                    "currentProgress": current_progress_for_task(pt),
                    "writeScope": s.write_scope,
                    "dependsOn": s.depends_on,
                    "dependents": dependents,
                    "deliveryOutcome": s.delivery_outcome,
                    "reportPath": cf.report_path,
                    "directive": s.directive,
                    "deliverableSummary": deliverable_summary,
                    "deliverableContent": deliverable_content,
                    "fullContentAvailable": full_content_available,
                    "activityFeed": build_activity_feed(s),
                    "technicalDetails": {
                        "taskId": s.task_id,
                        "parentTaskId": s.parent_task_id,
                        "ticketId": s.ticket_id,
                        "bugIds": s.bug_ids,
                        "ownerEpoch": s.owner_epoch,
                        "turnCount": s.turn_count,
                        "deliveryVersion": s.delivery_version,
                        "deliveryEventId": s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()),
                        "providerId": pt.live_stats.provider_id,
                        "model": pt.live_stats.model,
                        "totalTokens": pt.live_stats.total_tokens,
                        "workspaceCwd": s.workspace_cwd,
                        "reviewReceiptsCount": s.review_receipts.len(),
                    },
                    "availableOperations": pt.available_operations,
                    "updatedAt": s.updated_at,
                })
            };

            let mut col_pending: Vec<Value> = Vec::new();
            let mut col_in_progress: Vec<Value> = Vec::new();
            let mut col_pending_review: Vec<Value> = Vec::new();
            let mut done_candidates: Vec<(&ProjectedTask, Option<&'static str>, Option<&'static str>)> =
                Vec::new();
            let mut mine_count = 0usize;
            let mut succeeded_count = 0usize;
            let mut failed_count = 0usize;
            let mut stopped_count = 0usize;

            for pt in &scoped_tasks {
                let s = &pt.snapshot;
                let cf = &computed[s.task_id.as_str()];
                let owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&default_implicit);
                let issuer = s
                    .creator_id
                    .as_deref()
                    .or(s.manager_id.as_deref())
                    .unwrap_or("user");
                if owner == viewer || issuer == viewer {
                    mine_count += 1;
                }
                match cf.board_col {
                    ProjectCenterBoardColumn::Done => {
                        let (terminal_outcome, terminal_status_label) = match s.status {
                            TaskStatus::Failed => {
                                failed_count += 1;
                                (Some("failed"), Some("失败"))
                            }
                            TaskStatus::Stopped => {
                                stopped_count += 1;
                                (Some("stopped"), Some("已停止"))
                            }
                            TaskStatus::Succeeded => {
                                succeeded_count += 1;
                                (Some("succeeded"), Some("成功"))
                            }
                            _ => (Some("closed"), Some("已结束")),
                        };
                        done_candidates.push((pt, terminal_outcome, terminal_status_label));
                    }
                    ProjectCenterBoardColumn::Pending => {
                        col_pending.push(build_board_item(pt, None, None));
                    }
                    ProjectCenterBoardColumn::InProgress => {
                        col_in_progress.push(build_board_item(pt, None, None));
                    }
                    ProjectCenterBoardColumn::PendingReview => {
                        col_pending_review.push(build_board_item(pt, None, None));
                    }
                }
            }

            let done_total = done_candidates.len();
            done_candidates.sort_by(|(a, _, _), (b, _, _)| {
                let a_ts = a
                    .snapshot
                    .closed_at
                    .as_deref()
                    .unwrap_or(&a.snapshot.updated_at);
                let b_ts = b
                    .snapshot
                    .closed_at
                    .as_deref()
                    .unwrap_or(&b.snapshot.updated_at);
                b_ts.cmp(a_ts)
                    .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
            });
            let done_offset = opts.done_offset;
            let done_limit = opts.done_limit.map(|v| v.min(500)).unwrap_or(usize::MAX);
            let col_done: Vec<Value> = done_candidates
                .into_iter()
                .skip(done_offset)
                .take(done_limit)
                .map(|(pt, to, tsl)| build_board_item(pt, to, tsl))
                .collect();
            let done_has_more = done_offset.saturating_add(col_done.len()) < done_total;

            let swarm_board_root_id = root_filter
                .map(ToString::to_string)
                .or_else(|| active_roots.first().map(|r| r.snapshot.task_id.clone()))
                .or_else(|| root_tasks.first().map(|r| r.snapshot.task_id.clone()));
            let swarm_board = match swarm_board_root_id.as_deref() {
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
            };

            (
                Some(json!({
                    "scope": board_scope,
                    "rootTaskId": root_filter,
                    "goalTitle": board_goal_title,
                    "leader": board_leader,
                    "doneTotal": done_total,
                    "doneHasMore": done_has_more,
                    "counts": {
                        "all": scoped_tasks.len(),
                        "mine": mine_count,
                        "pendingReview": col_pending_review.len(),
                        "done": succeeded_count,
                        "ended": done_total,
                        "failed": failed_count,
                        "stopped": stopped_count,
                    },
                    "columns": {
                        "pending": col_pending,
                        "in_progress": col_in_progress,
                        "pending_review": col_pending_review,
                        "done": col_done,
                    },
                })),
                Some(swarm_board),
            )
        } else {
            (None, None)
        };

        // -------------------------------------------------------------------
        // Section 3: Members (Management vs Execution, dual Business + Runtime status)
        // -------------------------------------------------------------------
        let members_val: Option<Value> = if need_members {
            let mut mgmt_keys: Vec<(String, &'static str, &'static str, bool)> = Vec::new();
            if ha_types::is_global_project(pid) {
                let live = agent_live_map
                    .get(DEFAULT_CEO_AGENT_KEY)
                    .copied()
                    .unwrap_or(true);
                mgmt_keys.push((
                    DEFAULT_CEO_AGENT_KEY.to_string(),
                    "ceo",
                    "CEO (全局经理)",
                    live,
                ));
            } else {
                let exp_live = agent_live_map
                    .get(&default_explicit)
                    .copied()
                    .unwrap_or(true);
                let imp_live = agent_live_map
                    .get(&default_implicit)
                    .copied()
                    .unwrap_or(true);
                mgmt_keys.push((
                    default_explicit.clone(),
                    "explicit",
                    "项目经理 (Explicit)",
                    exp_live,
                ));
                mgmt_keys.push((
                    default_implicit.clone(),
                    "implicit",
                    "执行负责人 (Implicit)",
                    imp_live,
                ));
            }

            let management: Vec<Value> = mgmt_keys
                .into_iter()
                .map(|(akey, role_str, display_title, is_live)| {
                    let own_tasks: Vec<&ProjectedTask> = all_tasks
                        .iter()
                        .filter(|pt| {
                            pt.snapshot.subagent_role.is_none()
                                && (pt.snapshot.agent_key.as_deref() == Some(akey.as_str())
                                    || pt.snapshot.current_owner.as_deref()
                                        == Some(akey.as_str()))
                        })
                        .collect();
                    let active_owned_count = own_tasks
                        .iter()
                        .filter(|pt| {
                            computed[pt.snapshot.task_id.as_str()].board_col
                                != ProjectCenterBoardColumn::Done
                        })
                        .count();
                    let delegated_count = all_tasks
                        .iter()
                        .filter(|pt| {
                            computed[pt.snapshot.task_id.as_str()].board_col
                                != ProjectCenterBoardColumn::Done
                                && (pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                                    || pt.snapshot.manager_id.as_deref() == Some(akey.as_str()))
                                && (pt.snapshot.subagent_role.is_some()
                                    || pt.snapshot.agent_key.as_deref() != Some(akey.as_str()))
                        })
                        .count();
                    let pending_acceptance_count = all_tasks
                        .iter()
                        .filter(|pt| {
                            computed[pt.snapshot.task_id.as_str()].board_col
                                == ProjectCenterBoardColumn::PendingReview
                                && (pt.snapshot.manager_id.as_deref() == Some(akey.as_str())
                                    || pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                                    || pt.snapshot.current_owner.as_deref()
                                        == Some(akey.as_str()))
                        })
                        .count();

                    // Pick representative task by urgency: active Running > PendingReview > Waiting > latest own task
                    let rep = own_tasks
                        .iter()
                        .find(|pt| active_set.contains(&pt.snapshot.task_id))
                        .or_else(|| {
                            own_tasks.iter().find(|pt| {
                                computed[pt.snapshot.task_id.as_str()].board_col
                                    == ProjectCenterBoardColumn::PendingReview
                            })
                        })
                        .or_else(|| {
                            own_tasks.iter().find(|pt| {
                                computed[pt.snapshot.task_id.as_str()].board_col
                                    == ProjectCenterBoardColumn::Pending
                            })
                        })
                        .or_else(|| own_tasks.first())
                        .copied();

                    let in_active_pool = own_tasks
                        .iter()
                        .any(|pt| active_set.contains(&pt.snapshot.task_id));
                    let has_ever_run = own_tasks.iter().any(|pt| task_has_ever_run(&pt.snapshot));
                    let business_status = match rep {
                        Some(pt) => computed[pt.snapshot.task_id.as_str()].business_status,
                        None => evaluate_member_business_status(MemberBusinessStatusFacts {
                            has_task: false,
                            is_closed: false,
                            status: TaskStatus::Created,
                            has_unsatisfied_dependency: false,
                            awaits_review: false,
                            has_error: false,
                        })
                        .expect("idle business status"),
                    };
                    let runtime_status = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                        agent_offline: !is_live,
                        in_active_pool,
                        has_ever_run,
                    })
                    .expect("management runtime status");
                    let last_activity_at = own_tasks
                        .iter()
                        .map(|pt| {
                            if !pt.last_activity_at.is_empty() {
                                pt.last_activity_at.as_str()
                            } else {
                                pt.snapshot.updated_at.as_str()
                            }
                        })
                        .max()
                        .map(ToString::to_string);

                    json!({
                        "agentKey": akey,
                        "role": role_str,
                        "displayTitle": display_title,
                        "activeOwnedCount": active_owned_count,
                        "delegatedCount": delegated_count,
                        "pendingAcceptanceCount": pending_acceptance_count,
                        "businessStatus": business_status,
                        "runtimeStatus": runtime_status,
                        "lastActivityAt": last_activity_at,
                    })
                })
                .collect();

            let mut exec_tasks: Vec<&ProjectedTask> = all_tasks
                .iter()
                .filter(|pt| {
                    pt.snapshot.subagent_role.is_some()
                        || pt
                            .snapshot
                            .agent_key
                            .as_deref()
                            .map(|k| {
                                matches!(
                                    ConsoleAgentRole::from_agent_key(k),
                                    ConsoleAgentRole::Patrol | ConsoleAgentRole::Auditor
                                )
                            })
                            .unwrap_or(false)
                })
                .collect();
            exec_tasks.sort_by(|a, b| {
                let a_col = computed[a.snapshot.task_id.as_str()].board_col;
                let b_col = computed[b.snapshot.task_id.as_str()].board_col;
                let rank = |col: ProjectCenterBoardColumn, tid: &str| -> u8 {
                    if active_set.contains(tid) {
                        return 5;
                    }
                    match col {
                        ProjectCenterBoardColumn::InProgress => 4,
                        ProjectCenterBoardColumn::PendingReview => 3,
                        ProjectCenterBoardColumn::Pending => 2,
                        ProjectCenterBoardColumn::Done => 1,
                    }
                };
                let a_rank = rank(a_col, &a.snapshot.task_id);
                let b_rank = rank(b_col, &b.snapshot.task_id);
                b_rank
                    .cmp(&a_rank)
                    .then_with(|| b.snapshot.updated_at.cmp(&a.snapshot.updated_at))
                    .then_with(|| a.snapshot.task_id.cmp(&b.snapshot.task_id))
            });
            let mut seen_exec_members: HashSet<(String, &'static str)> = HashSet::new();
            let execution: Vec<Value> = exec_tasks
                .into_iter()
                .filter(|pt| {
                    let s = &pt.snapshot;
                    let agent_key = s
                        .agent_key
                        .as_deref()
                        .or(s.current_owner.as_deref())
                        .unwrap_or(&default_implicit);
                    let role = role_label_for_task(s);
                    seen_exec_members.insert((agent_key.to_string(), role))
                })
                .take(24)
                .map(|pt| {
                    let s = &pt.snapshot;
                    let cf = &computed[s.task_id.as_str()];
                    let agent_key = s
                        .agent_key
                        .as_deref()
                        .or(s.current_owner.as_deref())
                        .unwrap_or(&default_implicit);
                    let role = role_label_for_task(s);
                    let is_active_task = cf.board_col != ProjectCenterBoardColumn::Done;
                    let progress = current_progress_for_task(pt);
                    let last_act = if !pt.last_activity_at.is_empty() {
                        Some(pt.last_activity_at.clone())
                    } else if !s.updated_at.is_empty() {
                        Some(s.updated_at.clone())
                    } else {
                        None
                    };
                    json!({
                        "agentKey": agent_key,
                        "role": role,
                        "taskId": s.task_id,
                        "taskTitle": s.title,
                        "currentTaskId": is_active_task.then_some(s.task_id.as_str()),
                        "currentTaskTitle": is_active_task.then_some(s.title.as_str()),
                        "writeScope": s.write_scope,
                        "scope": s.write_scope,
                        "waitingReason": cf.waiting_reason,
                        "latestProgress": progress,
                        "lastProgress": progress,
                        "businessStatus": cf.business_status,
                        "runtimeStatus": cf.runtime_status,
                        "lastActivityAt": last_act,
                    })
                })
                .collect();

            Some(json!({
                "management": management,
                "execution": execution,
            }))
        } else {
            None
        };

        // -------------------------------------------------------------------
        // Section 4: Graph (Nodes + Decomposition vs Dependency Edges + Leaders)
        // -------------------------------------------------------------------
        let leaders: Vec<Value> = if need_graph || need_board {
            root_tasks
                .iter()
                .map(|root| {
                    json!({
                        "rootTaskId": root.snapshot.task_id,
                        "title": root.snapshot.title,
                        "leader": resolve_leader_for_root(root),
                        "isActive": is_root_active(root),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        let graph_val: Option<Value> = if need_graph {
            let graph_nodes: Vec<Value> = scoped_tasks
                .iter()
                .map(|pt| {
                    let s = &pt.snapshot;
                    let cf = &computed[s.task_id.as_str()];
                    let owner = s
                        .current_owner
                        .as_deref()
                        .or(s.agent_key.as_deref())
                        .unwrap_or(&default_implicit);
                    json!({
                        "taskId": s.task_id,
                        "title": s.title,
                        "owner": owner,
                        "role": role_label_for_task(s),
                        "status": s.status,
                        "businessStatus": cf.business_status,
                        "runtimeStatus": cf.runtime_status,
                        "waitingReason": cf.waiting_reason,
                        "deadProducer": cf.dead_producer,
                        "recoveryOwner": cf.recovery_owner,
                        "deliveryOutcome": s.delivery_outcome,
                        "reportPath": cf.report_path,
                    })
                })
                .collect();

            let mut graph_edges: Vec<Value> = Vec::new();
            for pt in &scoped_tasks {
                let s = &pt.snapshot;
                if let Some(parent_id) = s
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && scoped_ids.contains(*p))
                {
                    graph_edges.push(json!({
                        "from": parent_id,
                        "to": s.task_id,
                        "kind": "decomposition",
                        "satisfied": s.status == TaskStatus::Succeeded,
                        "waitingReason": Value::Null,
                    }));
                }
                for dep_id in &s.depends_on {
                    let (sat, reason) = dep_edges_meta
                        .get(&(dep_id.as_str(), s.task_id.as_str()))
                        .cloned()
                        .unwrap_or((false, None));
                    graph_edges.push(json!({
                        "from": dep_id,
                        "to": s.task_id,
                        "kind": "dependency",
                        "satisfied": sat,
                        "waitingReason": reason,
                    }));
                }
            }

            Some(json!({
                "nodes": graph_nodes,
                "edges": graph_edges,
                "leaders": leaders,
            }))
        } else if need_board {
            Some(json!({
                "leaders": leaders,
            }))
        } else {
            None
        };

        let mut resp = serde_json::Map::new();
        resp.insert("ok".into(), Value::Bool(true));
        resp.insert("unchanged".into(), Value::Bool(false));
        resp.insert("projectId".into(), json!(pid));
        resp.insert("projectName".into(), json!(project_name));
        resp.insert("rootTaskId".into(), json!(root_filter));
        resp.insert("section".into(), json!(section_key));
        resp.insert("tasksVersion".into(), json!(tasks_version));
        resp.insert("projectVersion".into(), json!(project_version));
        if let Some(ov) = overview_val {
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
