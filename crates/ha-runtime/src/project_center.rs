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
    abstract_graph_semantic_summary, abstract_graph_semantic_title, compute_graph_critical_path,
    evaluate_dead_upstream_audit_phase, evaluate_graph_critical_node_weight,
    evaluate_graph_edge_visual_kind, evaluate_graph_local_dep_status, evaluate_graph_socket_state,
    evaluate_graph_tree_global_status, evaluate_member_business_status,
    evaluate_member_runtime_status, evaluate_project_goal_stage, evaluate_task_needs_attention,
    format_dead_upstream_audit_marker, format_dead_upstream_cleanup_event_id,
    parse_dead_upstream_audit_marker, resolve_graph_semantic_role, task_has_ever_run,
    DeadUpstreamAuditPhaseFacts, GraphCriticalEdgeInput, GraphCriticalNodeInput,
    GraphEdgeVisualFacts, GraphLocalDepStatusFacts, GraphSocketStateFacts,
    GraphTreeGlobalStatusFacts, MemberBusinessStatus, MemberBusinessStatusFacts,
    MemberRuntimeStatus, MemberRuntimeStatusFacts, ProjectCenterBoardColumn,
    ProjectGoalStageFacts, TaskNeedsAttentionFacts, TaskNeedsAttentionKind,
};
use ha_types::{ApprovalKind, DesignSessionStatus, SubagentRole};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::Path;

fn downstream_awaits_upstream(s: &TaskSnapshot) -> bool {
    s.stage != Some(TaskStage::Closed)
        && (!s.status.is_terminal()
            || (s.status == TaskStatus::Failed
                && s.error.as_ref().is_some_and(|e| {
                    matches!(
                        e.code.as_str(),
                        "upstream_dependency_unrecoverable_no_producer"
                            | "upstream_dependency_failed"
                    )
                })))
}

fn dead_upstream_audit_summary_text(snap: &TaskSnapshot) -> String {
    let raw = snap
        .checkpoint
        .as_ref()
        .map(|c| c.summary.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.trim()))
        .unwrap_or("");
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() > 320 {
        format!("{}…", chars[..320].iter().collect::<String>())
    } else {
        raw.to_string()
    }
}

fn find_cleanup_task_for_audit<'a>(
    tasks: impl Iterator<Item = &'a TaskSnapshot>,
    audit_task_id: &str,
) -> Option<&'a TaskSnapshot> {
    let cleanup_event_id = format_dead_upstream_cleanup_event_id(audit_task_id);
    tasks
        .filter(|t| {
            !t.archived
                && (t.consumed_delivery_ids.iter().any(|x| x == &cleanup_event_id)
                    || t.directive.contains(&cleanup_event_id))
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
}

fn build_dead_upstream_audit_projection(
    audit_snap: &TaskSnapshot,
    cleanup_snap: Option<&TaskSnapshot>,
    active_set: &HashSet<String>,
    covered_task_ids: &[String],
) -> Value {
    let audit_live =
        audit_snap.stage != Some(TaskStage::Closed) && !audit_snap.status.is_terminal();
    let audit_running =
        audit_live && (active_set.contains(&audit_snap.task_id) || audit_snap.status == TaskStatus::Running);
    let audit_succeeded = !audit_live && audit_snap.status == TaskStatus::Succeeded;
    let cleanup_live = cleanup_snap.is_some_and(|c| {
        c.stage != Some(TaskStage::Closed) && !c.status.is_terminal()
    });
    let cleanup_succeeded = cleanup_snap.is_some_and(|c| {
        !cleanup_live && c.status == TaskStatus::Succeeded
    });
    let cleanup_failed = cleanup_snap.is_some_and(|c| {
        !cleanup_live
            && matches!(c.status, TaskStatus::Failed | TaskStatus::Stopped)
    });
    let dec = evaluate_dead_upstream_audit_phase(DeadUpstreamAuditPhaseFacts {
        has_audit: true,
        audit_live,
        audit_running,
        audit_succeeded,
        cleanup_live,
        cleanup_succeeded,
        cleanup_failed,
    })
    .expect("DEAD_UPSTREAM_AUDIT_PHASE_TABLE covers all boolean combinations");

    let audit_agent_key = audit_snap
        .agent_key
        .as_deref()
        .or(audit_snap.current_owner.as_deref())
        .unwrap_or("");
    let cleanup_agent_key = cleanup_snap.and_then(|c| {
        c.agent_key
            .as_deref()
            .or(c.current_owner.as_deref())
    });

    json!({
        "phase": dec.phase.as_str(),
        "phaseLabel": dec.label,
        "badgeCls": dec.badge_cls,
        "ctaLabel": dec.cta_label,
        "isLive": dec.is_live,
        "auditTaskId": audit_snap.task_id,
        "auditAgentKey": audit_agent_key,
        "auditOwnerLabel": "深度审计 Auditor",
        "auditStatus": audit_snap.status,
        "auditTitle": audit_snap.title,
        "auditSummary": dead_upstream_audit_summary_text(audit_snap),
        "coveredTaskIds": covered_task_ids,
        "cleanupTaskId": cleanup_snap.map(|c| c.task_id.as_str()),
        "cleanupAgentKey": cleanup_agent_key,
        "cleanupStatus": cleanup_snap.map(|c| c.status),
        "updatedAt": cleanup_snap.map(|c| c.updated_at.as_str()).unwrap_or(&audit_snap.updated_at),
    })
}

struct EvaluatedUpstreamDeps {
    has_unsatisfied_dep: bool,
    waiting_reason: Option<String>,
    dead_producer: bool,
    recovery_owner: Option<String>,
    dead_dep_ids: Vec<String>,
    edge_meta: Vec<(String, bool, Option<String>)>,
}

fn evaluate_task_upstream_deps(
    s: &TaskSnapshot,
    snaps_by_id: &HashMap<String, TaskSnapshot>,
    has_live_non_reviewer_child: bool,
    boot_check: bool,
) -> EvaluatedUpstreamDeps {
    let awaits_upstream = downstream_awaits_upstream(s);
    let mut has_unsatisfied_dep = has_live_non_reviewer_child;
    let mut waiting_reason: Option<String> = None;
    let mut dead_producer = false;
    let mut recovery_owner: Option<String> = None;
    let mut dead_dep_ids = Vec::new();
    let mut edge_meta = Vec::with_capacity(s.depends_on.len());

    for dep_id in &s.depends_on {
        let req = s
            .dependency_requirements
            .get(dep_id)
            .copied()
            .unwrap_or_default();
        let dep_snap = snaps_by_id.get(dep_id);
        let plan = evaluate_dependency_wait_edge_in_scope(dep_snap, req, snaps_by_id);
        match plan {
            Ok(p) => {
                let sat = p.readiness == DependencyReadiness::Satisfied;
                let reason_str = wait_reason_label_zh(p.wait_reason).map(ToString::to_string);
                edge_meta.push((dep_id.clone(), sat, reason_str.clone()));
                if awaits_upstream {
                    if !sat {
                        has_unsatisfied_dep = true;
                        if waiting_reason.is_none() {
                            waiting_reason = reason_str;
                        }
                    }
                    if p.requires_explicit_failure_recovery {
                        dead_producer = true;
                        dead_dep_ids.push(dep_id.clone());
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
                let msg = if boot_check {
                    "依赖状态异常".to_owned()
                } else {
                    format!("依赖状态异常：{err}")
                };
                edge_meta.push((dep_id.clone(), false, Some(msg.clone())));
                if awaits_upstream {
                    has_unsatisfied_dep = true;
                    dead_producer = true;
                    dead_dep_ids.push(dep_id.clone());
                    if waiting_reason.is_none() {
                        waiting_reason = Some(msg);
                    }
                }
            }
        }
    }

    EvaluatedUpstreamDeps {
        has_unsatisfied_dep,
        waiting_reason,
        dead_producer,
        recovery_owner,
        dead_dep_ids,
        edge_meta,
    }
}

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
                let opts = ProjectCenterOptions { section: Some("graph"), ..Default::default() };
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
        let (ctx, req) = crate::subjects::s11_projection::build_board_projection_inputs(
            self,
            ha_types::BoardProjectionMode::ProjectCenter,
            opts.viewer_agent_key.unwrap_or(""),
            Some(pid),
            Some(&opts),
            false,
            boot_check,
        );
        let admitted = crate::subjects::s11_projection::admit_board_projection(&ctx, req)
            .expect("ProjectCenter projection admission must succeed");
        let root_filter = admitted.root_task_id.as_deref();
        let section_key = admitted.section.as_str();
        let need_overview = admitted.need_overview;
        let need_board = admitted.need_board;
        let need_members = admitted.need_members;
        let need_graph = admitted.need_graph;
        let tasks_version = admitted.tasks_version;
        let s11_facts_by_id: HashMap<&str, &ha_types::ProjectedTaskBoardFacts> = admitted
            .projected_tasks
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();
        let unfinished = |stage: Option<TaskStage>, status: TaskStatus| {
            stage != Some(TaskStage::Closed) && !status.is_terminal()
        };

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
            let mut matching = st
                .tasks
                .values()
                .filter(|snap| {
                    Self::task_matches_project_in_state(snap, Some(pid), Some(prefix.as_str()), cwd_opt)
                        && !snap.archived
                        && !snap.is_design_member()
                        && !snap.is_memory_background()
                        && !snap.is_system_wakeup_or_diagnostic()
                });
            // Skip the UI version scan on boot and avoid projecting an entire history
            // for an idle project. The same predicate selects unfinished graph roots.
            let mut matched_snaps: Vec<&TaskSnapshot> = if boot_check {
                if !matching.any(|s| unfinished(s.stage, Self::effective_task_status_in_state(&st, s))) {
                    return Value::Null;
                }
                Vec::new()
            } else {
                matching.collect()
            };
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
                        let active = unfinished(snap.stage, snap.status);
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

            let eval = evaluate_task_upstream_deps(
                s,
                &snaps_by_id,
                has_live_non_reviewer_child,
                boot_check,
            );
            let has_unsatisfied_dep = eval.has_unsatisfied_dep;
            let mut waiting_reason = eval.waiting_reason;
            let dead_producer = eval.dead_producer;
            let recovery_owner = eval.recovery_owner;
            for (dep_id, sat, reason_str) in eval.edge_meta {
                if let Some(key) = s.depends_on.iter().find(|d| *d == &dep_id) {
                    dep_edges_meta.insert((key.as_str(), tid), (sat, reason_str));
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
            let s11_fact = s11_facts_by_id.get(tid);
            let awaits_review = s11_fact.is_some_and(|f| f.awaits_review);
            let board_col = s11_fact
                .map(|f| match f.center_column {
                    ha_types::ProjectedCenterColumnKind::Pending => ProjectCenterBoardColumn::Pending,
                    ha_types::ProjectedCenterColumnKind::InProgress => ProjectCenterBoardColumn::InProgress,
                    ha_types::ProjectedCenterColumnKind::PendingReview => ProjectCenterBoardColumn::PendingReview,
                    ha_types::ProjectedCenterColumnKind::Done => ProjectCenterBoardColumn::Done,
                })
                .unwrap_or(ProjectCenterBoardColumn::Pending);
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
            unfinished(pt.snapshot.stage, pt.snapshot.status)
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
        // Share the Project Center's graph scope, including closed parents with unfinished
        // descendants. Keep reports, approval text, directives and checkpoint bodies out.
        if boot_check {
            if active_roots.is_empty() {
                return Value::Null;
            }
            let graphs: Vec<_> = active_roots.iter().map(|root| {
                let nodes: Vec<_> = collect_subtree_ids(&root.snapshot.task_id)
                    .into_iter()
                    .filter(|id| is_node_active(by_id[id.as_str()]))
                    .map(|id| {
                        let pt = by_id[id.as_str()];
                        let s = &pt.snapshot;
                        let cf = &computed[id.as_str()];
                        // Keep the result of each unresolved edge, grouped by the scheduler's
                        // reason. A fan-in of historical producers need not occupy a whole request.
                        let mut waits: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                        for dep in &s.depends_on {
                            let (satisfied, reason) = &dep_edges_meta[&(dep.as_str(), id.as_str())];
                            if !satisfied {
                                waits.entry(reason.as_deref().unwrap_or_default()).or_default().push(dep);
                            }
                        }
                        let dependencies: Vec<_> = waits.into_iter().map(|(reason, ids)| {
                            json!({ "reason": reason, "count": ids.len(), "examples": ids.iter().take(4).collect::<Vec<_>>() })
                        }).collect();
                        let paused = Self::is_task_inference_paused_in_state(&self.read_state(), s);
                        let approval = s.pending_approval.as_ref().map(|a| {
                            let key = &a.current_approver;
                            let live = self.read_state().workspaces.global_projects.iter()
                                .flat_map(|p| &p.agents)
                                .find(|agent| &agent.key == key)
                                .map(|agent| agent.live)
                                .or_else(|| agent_live_map.get(key).copied());
                            json!({
                                "approver": key,
                                "requiresHuman": a.requires_human,
                                "live": live,
                                "paused": self.is_agent_paused(key),
                            })
                        });
                        json!({
                            "taskId": id,
                            "title": s.title.chars().take(72).collect::<String>(),
                            "parentTaskId": s.parent_task_id,
                            "parentStatus": s.parent_task_id.as_deref().and_then(|p| by_id.get(p)).map(|p| p.snapshot.status),
                            "owner": s.current_owner,
                            "role": role_label_for_task(s),
                            "status": s.status,
                            "stage": s.stage,
                            "active": pt.runtime_status == AgentRuntimeStatus::Busy,
                            "paused": paused,
                            "businessStatus": cf.business_status,
                            "runtimeStatus": cf.runtime_status,
                            "dependencyCount": s.depends_on.len(),
                            "unmetDependencies": dependencies,
                            "waitingOnTimer": pt.waiting_on_timer,
                            "pendingAsk": s.pending_ask.is_some(),
                            "approval": approval,
                            "deadProducer": cf.dead_producer,
                            "recoveryOwner": cf.recovery_owner,
                            "resumeCheckpointId": s.resume_checkpoint_id,
                        })
                    })
                    .collect();
                json!({
                    "rootTaskId": root.snapshot.task_id,
                    "rootStatus": root.snapshot.status,
                    "leader": resolve_leader_for_root(root),
                    "nodes": nodes,
                })
            }).collect();
            return json!({ "projectId": pid, "projectName": project_name, "graphs": graphs });
        }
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

            // Keep project-scoped `goal_stage` here rather than `admitted.goal_stage`: S11
            // currently aggregates across all projects and sets `is_attention` via
            // `is_attention_task_status` (marking routine `Waiting` tasks as needing attention),
            // whereas Project Center requires `pid`-scoped `all_tasks` and strict
            // `evaluate_task_needs_attention` + `PausedForHuman` design sessions.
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
            let history_limit = admitted.history_limit;
            let history_offset = admitted.history_offset;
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
            let deliverables_limit = admitted.deliverables_limit;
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

            let viewer = admitted.viewer_agent_key.as_str();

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
            let done_offset = admitted.done_offset;
            let done_limit = admitted.done_limit;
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
            // Resolve semantic tree root & depth for every task inside `by_id`.
            let resolve_tree_root_and_depth = |task_id: &str| -> (String, usize) {
                let mut cur = task_id;
                let mut depth = 0usize;
                let mut seen: HashSet<&str> = HashSet::new();
                while seen.insert(cur) {
                    let Some(pt) = by_id.get(cur) else {
                        break;
                    };
                    if let Some(parent_id) = pt
                        .snapshot
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty() && by_id.contains_key(*p) && !seen.contains(*p))
                    {
                        cur = parent_id;
                        depth += 1;
                    } else {
                        break;
                    }
                }
                (cur.to_string(), depth)
            };

            let leader_meta_by_root: HashMap<String, (String, bool)> = root_tasks
                .iter()
                .map(|r| {
                    (
                        r.snapshot.task_id.clone(),
                        (resolve_leader_for_root(r), is_root_active(r)),
                    )
                })
                .collect();

            struct RawGraphEdge {
                from: String,
                to: String,
                is_dependency: bool,
                satisfied: bool,
                waiting_reason: Option<String>,
                dead_target: bool,
            }

            let mut raw_edges: Vec<RawGraphEdge> = Vec::new();
            let mut downstream_count_by_id: HashMap<&str, usize> = HashMap::new();
            let mut incoming_dep_dead_by_id: HashMap<&str, bool> = HashMap::new();
            for pt in &scoped_tasks {
                let s = &pt.snapshot;
                let target_dead = computed[s.task_id.as_str()].dead_producer;
                if let Some(parent_id) = s
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && scoped_ids.contains(*p))
                {
                    raw_edges.push(RawGraphEdge {
                        from: parent_id.to_string(),
                        to: s.task_id.clone(),
                        is_dependency: false,
                        satisfied: s.status == TaskStatus::Succeeded,
                        waiting_reason: None,
                        dead_target: false,
                    });
                }
                for dep_id in &s.depends_on {
                    let (sat, reason) = dep_edges_meta
                        .get(&(dep_id.as_str(), s.task_id.as_str()))
                        .cloned()
                        .unwrap_or((false, None));
                    *downstream_count_by_id.entry(dep_id.as_str()).or_insert(0) += 1;
                    let req = s
                        .dependency_requirements
                        .get(dep_id)
                        .copied()
                        .unwrap_or_default();
                    let dep_is_dead = !sat
                        && target_dead
                        && evaluate_dependency_wait_edge_in_scope(
                            snaps_by_id.get(dep_id),
                            req,
                            &snaps_by_id,
                        )
                        .map(|p| p.requires_explicit_failure_recovery)
                        .unwrap_or(true);
                    if dep_is_dead {
                        incoming_dep_dead_by_id.insert(s.task_id.as_str(), true);
                    }
                    raw_edges.push(RawGraphEdge {
                        from: dep_id.clone(),
                        to: s.task_id.clone(),
                        is_dependency: true,
                        satisfied: sat,
                        waiting_reason: reason,
                        dead_target: dep_is_dead,
                    });
                }
            }

            // Precompute semantic fields & group scoped tasks into decomposition trees.
            let mut semantic_title_by_id: HashMap<String, String> = HashMap::new();
            let mut record_badges_by_id: HashMap<String, Vec<String>> = HashMap::new();
            let mut semantic_summary_by_id: HashMap<String, String> = HashMap::new();
            let mut semantic_role_by_id: HashMap<String, &'static str> = HashMap::new();
            let mut tree_root_by_id: HashMap<String, String> = HashMap::new();
            let mut tree_depth_by_id: HashMap<String, usize> = HashMap::new();
            let mut tasks_by_tree: HashMap<String, Vec<&ProjectedTask>> = HashMap::new();

            for pt in &scoped_tasks {
                let s = &pt.snapshot;
                let cf = &computed[s.task_id.as_str()];
                let (tree_root, depth) = resolve_tree_root_and_depth(&s.task_id);
                let (sem_title, badges) = abstract_graph_semantic_title(&s.title, &s.bug_ids);
                let ckpt_summary = s.checkpoint.as_ref().map(|c| c.summary.as_str());
                let sem_summary = abstract_graph_semantic_summary(
                    cf.waiting_reason.as_deref(),
                    ckpt_summary,
                    s.delivery_outcome,
                    &s.directive,
                );
                let role_raw = role_label_for_task(s);
                let sem_role = resolve_graph_semantic_role(role_raw).unwrap_or("任务执行");

                semantic_title_by_id.insert(s.task_id.clone(), sem_title);
                record_badges_by_id.insert(s.task_id.clone(), badges);
                semantic_summary_by_id.insert(s.task_id.clone(), sem_summary);
                semantic_role_by_id.insert(s.task_id.clone(), sem_role);
                tree_root_by_id.insert(s.task_id.clone(), tree_root.clone());
                tree_depth_by_id.insert(s.task_id.clone(), depth);
                tasks_by_tree.entry(tree_root).or_default().push(*pt);
            }

            // Order trees to match `root_tasks` (active roots first, updated_at desc).
            let mut ordered_tree_ids: Vec<String> = Vec::new();
            let mut seen_trees: HashSet<String> = HashSet::new();
            for r in &root_tasks {
                if tasks_by_tree.contains_key(&r.snapshot.task_id)
                    && seen_trees.insert(r.snapshot.task_id.clone())
                {
                    ordered_tree_ids.push(r.snapshot.task_id.clone());
                }
            }
            for tid in tasks_by_tree.keys() {
                if seen_trees.insert(tid.clone()) {
                    ordered_tree_ids.push(tid.clone());
                }
            }

            let mut critical_nodes_set: HashSet<String> = HashSet::new();
            let mut critical_edges_set: HashSet<String> = HashSet::new();
            let mut bottleneck_nodes_set: HashSet<String> = HashSet::new();
            let mut tree_summaries: Vec<Value> = Vec::new();

            let mut total_done_nodes = 0usize;
            let mut total_waiting_nodes = 0usize;
            let mut total_dead_nodes = 0usize;
            let mut total_review_nodes = 0usize;
            let mut total_active_nodes = 0usize;
            let mut all_trees_succeeded = !ordered_tree_ids.is_empty();
            let mut active_trees_count = 0usize;
            let mut primary_bottleneck: Option<(u32, String, String, String)> = None;

            for tree_id in &ordered_tree_ids {
                let tree_pts = &tasks_by_tree[tree_id];
                let tree_member_set: HashSet<&str> =
                    tree_pts.iter().map(|pt| pt.snapshot.task_id.as_str()).collect();

                let mut crit_nodes: Vec<GraphCriticalNodeInput> = Vec::with_capacity(tree_pts.len());
                let mut done_nodes = 0usize;
                let mut waiting_nodes = 0usize;
                let mut dead_nodes = 0usize;
                let mut review_nodes = 0usize;
                let mut active_nodes = 0usize;
                let mut tree_all_succeeded = true;

                for pt in tree_pts {
                    let s = &pt.snapshot;
                    let cf = &computed[s.task_id.as_str()];
                    let weight =
                        evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status)
                            .unwrap_or(10);
                    let finished =
                        s.stage == Some(TaskStage::Closed) || s.status.is_terminal();
                    crit_nodes.push(GraphCriticalNodeInput {
                        task_id: s.task_id.clone(),
                        weight,
                        finished,
                    });
                    if cf.dead_producer {
                        dead_nodes += 1;
                    }
                    if matches!(cf.business_status, MemberBusinessStatus::WaitingDependency) {
                        waiting_nodes += 1;
                    }
                    if matches!(cf.business_status, MemberBusinessStatus::PendingReview) {
                        review_nodes += 1;
                    }
                    if is_node_active(pt) {
                        active_nodes += 1;
                    }
                    if cf.business_status == MemberBusinessStatus::Completed {
                        done_nodes += 1;
                    }
                    if s.status != TaskStatus::Succeeded {
                        tree_all_succeeded = false;
                    }
                }

                let crit_edges: Vec<GraphCriticalEdgeInput> = raw_edges
                    .iter()
                    .filter(|e| {
                        tree_member_set.contains(e.from.as_str())
                            && tree_member_set.contains(e.to.as_str())
                    })
                    .map(|e| GraphCriticalEdgeInput {
                        from: e.from.clone(),
                        to: e.to.clone(),
                        is_dependency: e.is_dependency,
                    })
                    .collect();

                let cp = compute_graph_critical_path(&crit_nodes, &crit_edges);
                for nid in &cp.node_ids {
                    critical_nodes_set.insert(nid.clone());
                }
                for ek in &cp.edge_keys {
                    critical_edges_set.insert(ek.clone());
                }
                if let Some(ref bn_id) = cp.bottleneck_task_id {
                    bottleneck_nodes_set.insert(bn_id.clone());
                    let bn_weight = by_id
                        .get(bn_id.as_str())
                        .and_then(|_pt| {
                            let cf = &computed[bn_id.as_str()];
                            evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status)
                                .ok()
                        })
                        .unwrap_or(1);
                    let bn_title = semantic_title_by_id
                        .get(bn_id)
                        .cloned()
                        .unwrap_or_else(|| bn_id.clone());
                    if primary_bottleneck
                        .as_ref()
                        .is_none_or(|(best_w, _, _, _)| bn_weight > *best_w)
                    {
                        primary_bottleneck =
                            Some((bn_weight, bn_id.clone(), bn_title.clone(), tree_id.clone()));
                    }
                }

                let global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
                    has_dead_nodes: dead_nodes > 0,
                    has_waiting_nodes: waiting_nodes > 0,
                    has_review_nodes: review_nodes > 0,
                    has_active_nodes: active_nodes > 0,
                    all_succeeded: tree_all_succeeded,
                })
                .expect("GRAPH_TREE_GLOBAL_STATUS_TABLE covers all combinations");

                total_done_nodes += done_nodes;
                total_waiting_nodes += waiting_nodes;
                total_dead_nodes += dead_nodes;
                total_review_nodes += review_nodes;
                total_active_nodes += active_nodes;
                if !tree_all_succeeded {
                    all_trees_succeeded = false;
                }

                let (tree_leader, tree_is_active) = leader_meta_by_root
                    .get(tree_id)
                    .cloned()
                    .unwrap_or_else(|| (default_implicit.clone(), active_nodes > 0));
                if tree_is_active {
                    active_trees_count += 1;
                }
                let root_pt = by_id.get(tree_id.as_str());
                let raw_root_title = root_pt
                    .map(|p| p.snapshot.title.clone())
                    .unwrap_or_else(|| tree_id.clone());
                let sem_root_title = semantic_title_by_id
                    .get(tree_id)
                    .cloned()
                    .unwrap_or_else(|| raw_root_title.clone());
                let root_badges = record_badges_by_id.get(tree_id).cloned().unwrap_or_default();
                let node_ids_list: Vec<String> = tree_pts
                    .iter()
                    .map(|pt| pt.snapshot.task_id.clone())
                    .collect();
                let bottleneck_title = cp
                    .bottleneck_task_id
                    .as_ref()
                    .and_then(|id| semantic_title_by_id.get(id).cloned());

                tree_summaries.push(json!({
                    "rootTaskId": tree_id,
                    "title": raw_root_title,
                    "semanticTitle": sem_root_title,
                    "recordBadges": root_badges,
                    "leader": tree_leader,
                    "isActive": tree_is_active,
                    "globalStatus": global_dec.status.as_str(),
                    "globalStatusLabel": global_dec.label,
                    "globalStatusBadgeCls": global_dec.badge_cls,
                    "doneNodes": done_nodes,
                    "totalNodes": tree_pts.len(),
                    "waitingNodes": waiting_nodes,
                    "deadNodes": dead_nodes,
                    "criticalPathNodeIds": cp.node_ids,
                    "criticalPathEdgeKeys": cp.edge_keys,
                    "bottleneckTaskId": cp.bottleneck_task_id,
                    "bottleneckTitle": bottleneck_title,
                    "nodeIds": node_ids_list,
                }));
            }

            let graph_edges: Vec<Value> = raw_edges
                .iter()
                .map(|e| {
                    let edge_key = format!("{}->{}", e.from, e.to);
                    let on_cp = critical_edges_set.contains(&edge_key);
                    let visual_kind = evaluate_graph_edge_visual_kind(GraphEdgeVisualFacts {
                        is_dependency: e.is_dependency,
                        on_critical_path: on_cp,
                        dead_producer: e.dead_target,
                        satisfied: e.satisfied,
                    })
                    .unwrap_or(if e.is_dependency { "dependency_waiting" } else { "decomposition" });
                    json!({
                        "from": e.from,
                        "to": e.to,
                        "kind": if e.is_dependency { "dependency" } else { "decomposition" },
                        "satisfied": e.satisfied,
                        "waitingReason": e.waiting_reason,
                        "onCriticalPath": on_cp,
                        "visualKind": visual_kind,
                    })
                })
                .collect();

            let dead_node_ids_in_scope: HashSet<&str> = scoped_tasks
                .iter()
                .filter(|pt| computed[pt.snapshot.task_id.as_str()].dead_producer)
                .map(|pt| pt.snapshot.task_id.as_str())
                .collect();

            let mut project_audits: Vec<(&TaskSnapshot, Vec<String>)> = all_tasks
                .iter()
                .filter(|pt| {
                    let s = &pt.snapshot;
                    !s.archived
                        && (s.subagent_role == Some(SubagentRole::Auditor)
                            || s.task_category == ha_types::TaskCategory::DeepAudit)
                })
                .filter_map(|pt| {
                    let (marker_pid, covered) =
                        parse_dead_upstream_audit_marker(&pt.snapshot.directive)?;
                    (marker_pid == pid).then_some((&pt.snapshot, covered))
                })
                .collect();
            project_audits.sort_by(|(a_snap, a_cov), (b_snap, b_cov)| {
                let is_live = |s: &TaskSnapshot| {
                    s.stage != Some(TaskStage::Closed) && !s.status.is_terminal()
                };
                let overlaps_dead = |cov: &[String]| {
                    cov.iter()
                        .any(|id| dead_node_ids_in_scope.contains(id.as_str()))
                };
                is_live(b_snap)
                    .cmp(&is_live(a_snap))
                    .then_with(|| overlaps_dead(b_cov).cmp(&overlaps_dead(a_cov)))
                    .then_with(|| b_snap.updated_at.cmp(&a_snap.updated_at))
            });

            let project_audit_projection: Option<Value> = project_audits.first().map(
                |(audit_snap, covered)| {
                    let cleanup_snap = find_cleanup_task_for_audit(
                        all_tasks.iter().map(|pt| &pt.snapshot),
                        &audit_snap.task_id,
                    );
                    build_dead_upstream_audit_projection(
                        audit_snap,
                        cleanup_snap,
                        &active_set,
                        covered,
                    )
                },
            );

            let node_audit_by_id: HashMap<&str, Value> = dead_node_ids_in_scope
                .iter()
                .filter_map(|&dead_tid| {
                    let (audit_snap, covered) = project_audits
                        .iter()
                        .find(|(_, cov)| cov.iter().any(|id| id == dead_tid))?;
                    let cleanup_snap = find_cleanup_task_for_audit(
                        all_tasks.iter().map(|pt| &pt.snapshot),
                        &audit_snap.task_id,
                    );
                    Some((
                        dead_tid,
                        build_dead_upstream_audit_projection(
                            audit_snap,
                            cleanup_snap,
                            &active_set,
                            covered,
                        ),
                    ))
                })
                .collect();

            let graph_nodes: Vec<Value> = scoped_tasks
                .iter()
                .map(|pt| {
                    let s = &pt.snapshot;
                    let tid = s.task_id.as_str();
                    let cf = &computed[tid];
                    let owner = s
                        .current_owner
                        .as_deref()
                        .or(s.agent_key.as_deref())
                        .unwrap_or(&default_implicit);
                    let in_edges: Vec<&RawGraphEdge> =
                        raw_edges.iter().filter(|e| e.to == tid).collect();
                    let out_edges: Vec<&RawGraphEdge> =
                        raw_edges.iter().filter(|e| e.from == tid).collect();
                    let on_cp = critical_nodes_set.contains(tid);
                    let critical_role = if bottleneck_nodes_set.contains(tid) {
                        "bottleneck"
                    } else if on_cp {
                        "path"
                    } else {
                        "none"
                    };

                    let in_socket = evaluate_graph_socket_state(GraphSocketStateFacts {
                        has_links: !in_edges.is_empty(),
                        on_critical_path: on_cp
                            && in_edges
                                .iter()
                                .any(|e| critical_edges_set.contains(&format!("{}->{}", e.from, e.to))),
                        has_dead_link: in_edges.iter().any(|e| e.dead_target),
                        has_waiting_link: in_edges
                            .iter()
                            .any(|e| e.is_dependency && !e.satisfied && !e.dead_target),
                        has_dependency_link: in_edges.iter().any(|e| e.is_dependency),
                    })
                    .map(|st| st.as_str())
                    .unwrap_or("none");

                    let out_socket = evaluate_graph_socket_state(GraphSocketStateFacts {
                        has_links: !out_edges.is_empty(),
                        on_critical_path: on_cp
                            && out_edges
                                .iter()
                                .any(|e| critical_edges_set.contains(&format!("{}->{}", e.from, e.to))),
                        has_dead_link: out_edges.iter().any(|e| e.dead_target),
                        has_waiting_link: out_edges
                            .iter()
                            .any(|e| e.is_dependency && !e.satisfied && !e.dead_target),
                        has_dependency_link: out_edges.iter().any(|e| e.is_dependency),
                    })
                    .map(|st| st.as_str())
                    .unwrap_or("none");

                    let upstream_total = s.depends_on.len();
                    let mut upstream_satisfied = 0usize;
                    let mut waiting_on_titles: Vec<String> = Vec::new();
                    for dep_id in &s.depends_on {
                        let sat = dep_edges_meta
                            .get(&(dep_id.as_str(), tid))
                            .is_some_and(|(ok, _)| *ok);
                        if sat {
                            upstream_satisfied += 1;
                        } else {
                            let label = semantic_title_by_id
                                .get(dep_id)
                                .cloned()
                                .or_else(|| snaps_by_id.get(dep_id).map(|ds| ds.title.clone()))
                                .unwrap_or_else(|| dep_id.clone());
                            waiting_on_titles.push(label);
                        }
                    }
                    let has_dead_upstream =
                        cf.dead_producer || incoming_dep_dead_by_id.get(tid).copied().unwrap_or(false);
                    let local_dep = evaluate_graph_local_dep_status(GraphLocalDepStatusFacts {
                        has_upstream: upstream_total > 0,
                        has_dead_upstream,
                        all_satisfied: upstream_total > 0 && upstream_satisfied == upstream_total,
                    })
                    .expect("GRAPH_LOCAL_DEP_STATUS_TABLE covers all combinations");

                    let parent_in_scope = s
                        .parent_task_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty() && scoped_ids.contains(*p));

                    json!({
                        "taskId": s.task_id,
                        "title": s.title,
                        "semanticTitle": semantic_title_by_id.get(tid).cloned().unwrap_or_else(|| s.title.clone()),
                        "semanticRoleLabel": semantic_role_by_id.get(tid).copied().unwrap_or("任务执行"),
                        "semanticSummary": semantic_summary_by_id.get(tid).cloned().unwrap_or_default(),
                        "recordBadges": record_badges_by_id.get(tid).cloned().unwrap_or_default(),
                        "treeRootId": tree_root_by_id.get(tid).cloned().unwrap_or_else(|| s.task_id.clone()),
                        "treeDepth": tree_depth_by_id.get(tid).copied().unwrap_or(0),
                        "parentTaskId": parent_in_scope,
                        "owner": owner,
                        "role": role_label_for_task(s),
                        "status": s.status,
                        "businessStatus": cf.business_status,
                        "runtimeStatus": cf.runtime_status,
                        "waitingReason": cf.waiting_reason,
                        "deadProducer": cf.dead_producer,
                        "recoveryOwner": cf.recovery_owner,
                        "deadUpstreamAudit": node_audit_by_id.get(tid).cloned(),
                        "deliveryOutcome": s.delivery_outcome,
                        "reportPath": cf.report_path,
                        "localDepStatus": local_dep.status.as_str(),
                        "localDepLabel": local_dep.label,
                        "localDepBadgeCls": local_dep.badge_cls,
                        "upstreamTotal": upstream_total,
                        "upstreamSatisfied": upstream_satisfied,
                        "waitingOnTitles": waiting_on_titles,
                        "downstreamCount": downstream_count_by_id.get(tid).copied().unwrap_or(0),
                        "onCriticalPath": on_cp,
                        "criticalRole": critical_role,
                        "inSocket": in_socket,
                        "outSocket": out_socket,
                    })
                })
                .collect();

            let project_global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
                has_dead_nodes: total_dead_nodes > 0,
                has_waiting_nodes: total_waiting_nodes > 0,
                has_review_nodes: total_review_nodes > 0,
                has_active_nodes: total_active_nodes > 0,
                all_succeeded: all_trees_succeeded,
            })
            .expect("GRAPH_TREE_GLOBAL_STATUS_TABLE covers all combinations");

            let global_summary = json!({
                "globalStatus": project_global_dec.status.as_str(),
                "globalStatusLabel": project_global_dec.label,
                "globalStatusBadgeCls": project_global_dec.badge_cls,
                "activeTrees": active_trees_count,
                "totalTrees": tree_summaries.len(),
                "doneNodes": total_done_nodes,
                "totalNodes": scoped_tasks.len(),
                "waitingNodes": total_waiting_nodes,
                "deadNodes": total_dead_nodes,
                "bottleneckTaskId": primary_bottleneck.as_ref().map(|(_, id, _, _)| id.clone()),
                "bottleneckTitle": primary_bottleneck.as_ref().map(|(_, _, t, _)| t.clone()),
                "bottleneckTreeRootId": primary_bottleneck.as_ref().map(|(_, _, _, r)| r.clone()),
            });

            Some(json!({
                "nodes": graph_nodes,
                "edges": graph_edges,
                "leaders": leaders,
                "trees": tree_summaries,
                "globalSummary": global_summary,
                "deadUpstreamAudit": project_audit_projection,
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

    /// Dispatches a dedicated read-only `<pid>:auditor` (`SubagentRole::Auditor` /
    /// `TaskCategory::DeepAudit`) task inspecting dead-upstream blocked nodes in `project_id`,
    /// reusing any active audit covering the same scope.
    pub fn dispatch_dead_upstream_audit(
        self: &Arc<Self>,
        project_id: &str,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, ha_types::KernelError> {
        let pid = ha_types::canonical_project_id(project_id).to_string();
        if pid.is_empty() {
            return Err(ha_types::KernelError::Invalid("projectId 不能为空".into()));
        }
        let requested_filter: HashSet<String> = task_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let (targets, dead_upstream_snaps, all_snaps_count, existing_reused) = {
            let st = self.read_state();
            let snaps_by_id: HashMap<String, TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && !t.is_design_member()
                        && !t.is_memory_background()
                        && !t.is_system_wakeup_or_diagnostic()
                        && self.task_belongs_to_project(t, &pid)
                })
                .map(|t| (t.task_id.clone(), t.clone()))
                .collect();

            let mut matched: Vec<(TaskSnapshot, EvaluatedUpstreamDeps)> = snaps_by_id
                .values()
                .filter_map(|snap| {
                    if !requested_filter.is_empty() && !requested_filter.contains(&snap.task_id) {
                        return None;
                    }
                    let eval = evaluate_task_upstream_deps(snap, &snaps_by_id, false, false);
                    if eval.dead_producer {
                        Some((snap.clone(), eval))
                    } else {
                        None
                    }
                })
                .collect();
            matched.sort_by(|a, b| a.0.task_id.cmp(&b.0.task_id));

            let mut upstream_ids: Vec<String> = matched
                .iter()
                .flat_map(|(_, eval)| eval.dead_dep_ids.iter().cloned())
                .collect();
            upstream_ids.sort();
            upstream_ids.dedup();

            let upstream_snaps: Vec<(String, Option<TaskSnapshot>)> = upstream_ids
                .into_iter()
                .map(|uid| {
                    let found = snaps_by_id
                        .get(&uid)
                        .cloned()
                        .or_else(|| st.tasks.get(&uid).cloned());
                    (uid, found)
                })
                .collect();

            let sorted_ids: Vec<String> = matched.iter().map(|(s, _)| s.task_id.clone()).collect();
            let existing = if sorted_ids.is_empty() {
                None
            } else {
                st.tasks.values().find(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && !t.status.is_terminal()
                        && (t.subagent_role == Some(SubagentRole::Auditor)
                            || t.task_category == ha_types::TaskCategory::DeepAudit)
                        && self.task_belongs_to_project(t, &pid)
                        && parse_dead_upstream_audit_marker(&t.directive).is_some_and(
                            |(marker_pid, covered)| {
                                marker_pid == pid
                                    && sorted_ids.iter().all(|id| covered.iter().any(|c| c == id))
                            },
                        )
                }).map(|t| t.task_id.clone())
            };
            (matched, upstream_snaps, snaps_by_id.len(), existing)
        };

        if targets.is_empty() {
            return Err(ha_types::KernelError::Invalid(format!(
                "项目 `{pid}` 当前不存在需要审计的死上游阻塞任务（已扫描 {all_snaps_count} 个项目任务）。"
            )));
        }

        let audited_task_ids: Vec<String> = targets.iter().map(|(s, _)| s.task_id.clone()).collect();
        let dead_upstream_ids: Vec<String> = dead_upstream_snaps.iter().map(|(id, _)| id.clone()).collect();

        if let Some(existing_tid) = existing_reused {
            if let Some(existing_proj) = self.get_task(&existing_tid) {
                let projection = {
                    let st = self.read_state();
                    let covered = parse_dead_upstream_audit_marker(&existing_proj.snapshot.directive)
                        .map(|(_, ids)| ids)
                        .unwrap_or_else(|| audited_task_ids.clone());
                    let cleanup_snap = find_cleanup_task_for_audit(
                        st.tasks.values(),
                        &existing_proj.snapshot.task_id,
                    );
                    build_dead_upstream_audit_projection(
                        &existing_proj.snapshot,
                        cleanup_snap,
                        &st.active,
                        &covered,
                    )
                };
                return Ok(json!({
                    "ok": true,
                    "reused": true,
                    "projectId": pid,
                    "auditedCount": audited_task_ids.len(),
                    "auditedTaskIds": audited_task_ids,
                    "deadUpstreamIds": dead_upstream_ids,
                    "auditTaskId": projection["auditTaskId"],
                    "auditAgentKey": projection["auditAgentKey"],
                    "auditOwnerLabel": projection["auditOwnerLabel"],
                    "phase": projection["phase"],
                    "phaseLabel": projection["phaseLabel"],
                    "badgeCls": projection["badgeCls"],
                    "ctaLabel": projection["ctaLabel"],
                    "isLive": projection["isLive"],
                    "deadUpstreamAudit": projection,
                    "task": existing_proj,
                }));
            }
        }

        let scope_marker = format_dead_upstream_audit_marker(&pid, &audited_task_ids);
        let downstream_lines: Vec<String> = targets
            .iter()
            .map(|(s, eval)| {
                let err_info = s
                    .error
                    .as_ref()
                    .map(|e| format!("{}: {}", e.code, e.message))
                    .unwrap_or_else(|| "无错误记录".into());
                let bugs = if s.bug_ids.is_empty() {
                    "无".into()
                } else {
                    s.bug_ids.join(", ")
                };
                format!(
                    "- **{}**（`{}`）\n  - 状态：`{:?}` / stage=`{:?}` · parent=`{}` · ticket=`{}` · bugIds=`{}`\n  - 死上游依赖：`{}` · 原因：`{}` · 恢复责任人：`{}`\n  - 错误：`{}`",
                    s.title,
                    s.task_id,
                    s.status,
                    s.stage,
                    s.parent_task_id.as_deref().unwrap_or("无"),
                    s.ticket_id.as_deref().unwrap_or("无"),
                    bugs,
                    eval.dead_dep_ids.join(", "),
                    eval.waiting_reason.as_deref().unwrap_or("上游已终止"),
                    eval.recovery_owner.as_deref().unwrap_or("未指定"),
                    err_info,
                )
            })
            .collect();

        let upstream_lines: Vec<String> = dead_upstream_snaps
            .iter()
            .map(|(uid, snap_opt)| match snap_opt {
                Some(u) => {
                    let sum = u
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("无交付摘要");
                    let err_info = u
                        .error
                        .as_ref()
                        .map(|e| format!("{}: {}", e.code, e.message))
                        .unwrap_or_else(|| "无".into());
                    format!(
                        "- **{}**（`{}`）：status=`{:?}` / stage=`{:?}` / archived=`{}` · error=`{}` · summary=`{}`",
                        u.title,
                        uid,
                        u.status,
                        u.stage,
                        u.archived,
                        err_info,
                        sum.chars().take(180).collect::<String>(),
                    )
                }
                None => format!("- `{uid}`：任务记录不存在（已缺失或不可见）"),
            })
            .collect();

        let focus_block = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|f| format!("\n\n## 用户补充关注点\n{f}"))
            .unwrap_or_default();

        let auditor_key = Self::resolve_auditor_agent_key(Some(&pid));
        let cwd = self.find_project_cwd(&pid);
        let title = if audited_task_ids.len() == 1 {
            let clean: String = targets[0].0.title.chars().take(64).collect();
            format!("[深度审计 · 死上游] {clean}")
        } else {
            format!("[深度审计 · 死上游] 核查 {} 个死上游阻塞节点", audited_task_ids.len())
        };
        let directive = format!(
            "[死上游一键深度审计 · `{scope_marker}`]\n\
你是独立只读深度审计 Agent（`{auditor_key}`），请对以下项目 `{pid}` 的死上游阻塞任务及其终止的上游依赖逐一进行只读审计（严禁修改代码、严禁改单）：\n\
核心目的：核实每个任务是否已被替代、过时、重复或不可恢复，并给出明确处置建议；你结束（`turn.end(outcome=\"succeeded\")`）后，内核会自动将你确认「可关闭清理」的清单交由项目显式 Agent 执行 `task.close`。\n\n\
## 一、待审计的死上游阻塞下游任务（{} 个）\n{}\n\n\
## 二、涉及的已终止/异常上游依赖（{} 个）\n{}{}\n\n\
## 三、只读审计与交付要求\n\
1. 使用内置 `swarm.read` / `swarm.list` / `code.search` / `read_file` 核查任务上下文、关联 Bug/Ticket 是否已有后续替代交付；只做只读核验。\n\
2. 逐条给出判定：`可关闭清理`（说明已过时/重复/已被哪个任务替代/应传 `outcome=stopped` 或 `failed` 及清理原因）或 `保留待恢复`（说明保留原因、恢复责任人与下一步动作）。\n\
3. 完成后调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\", summary=\"...\")` 提交报告，必须在 `### 核心结果与证据` 中输出逐条处置表（`taskId | 判定（可关闭清理 / 保留待恢复） | 建议 outcome | 原因`）。",
            audited_task_ids.len(),
            downstream_lines.join("\n"),
            dead_upstream_ids.len(),
            upstream_lines.join("\n"),
            focus_block,
        );

        let created = self.spawn_deep_audit_task(
            Some(Self::new_audit_task_id()),
            title,
            directive,
            Some(pid.clone()),
            None,
            cwd,
            auditor_key,
        )?;
        self.broadcast_update(
            "task.updated",
            json!({ "projectId": pid, "deadUpstreamAuditTaskId": created.snapshot.task_id }),
        );
        let projection = {
            let st = self.read_state();
            build_dead_upstream_audit_projection(
                &created.snapshot,
                None,
                &st.active,
                &audited_task_ids,
            )
        };
        Ok(json!({
            "ok": true,
            "reused": false,
            "projectId": pid,
            "auditedCount": audited_task_ids.len(),
            "auditedTaskIds": audited_task_ids,
            "deadUpstreamIds": dead_upstream_ids,
            "auditTaskId": projection["auditTaskId"],
            "auditAgentKey": projection["auditAgentKey"],
            "auditOwnerLabel": projection["auditOwnerLabel"],
            "phase": projection["phase"],
            "phaseLabel": projection["phaseLabel"],
            "badgeCls": projection["badgeCls"],
            "ctaLabel": projection["ctaLabel"],
            "isLive": projection["isLive"],
            "deadUpstreamAudit": projection,
            "task": created,
        }))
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
    let rt = KernelRuntime::new(ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    })), true);
    let ws = rt.create_workspace("history", dir.0.to_str().unwrap());
    let pid = &ws.projects[0].id;
    let root = rt.create_task(TaskCreateInput {
        title: "Long-running root".into(),
        directive: "business input".into(),
        project_id: Some(pid.clone()),
        agent_key: Some(format!("{pid}:implicit")),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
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
    assert_eq!(budget.decide(Stage::Auxiliary, cost), Action::Send, "{cost} tokens");
    assert_eq!(facts["graphs"].as_array().unwrap().len(), 2);
    assert!(!facts.to_string().contains("finished-"));
    assert!(facts.to_string().contains("failed-upstream"));
    let blocked = facts["graphs"].as_array().unwrap().iter()
        .flat_map(|g| g["nodes"].as_array().unwrap())
        .find(|n| n["taskId"] == "blocked").unwrap();
    assert_eq!(blocked["deadProducer"], true);
}
