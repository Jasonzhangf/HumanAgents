// @chip:circuit-pure
//! S11 Project Center Read-Model `CompositeChip` Circuits (`S11_PROJECTION`).
//!
//! Pure, zero-async, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` pipelines
//! replacing the procedural `project_center_data` assembly in `ha-runtime`:
//! 1. `S11ProjectOverview`: `IndexProjectTaskTopology -> AdjudicateOverviewAndDeliverables`
//! 2. `S11ProjectBoard`: `IndexProjectBoardScope -> AdjudicateProjectBoard`
//! 3. `S11MemberDualStatus`: `AggregateManagementMemberLoad -> RankExecutionMemberDualStatus`
//! 4. `S11ExecutionGraph`: `SynthesizeDecompositionAndDepEdges -> ComputeCriticalPathAndAuditOverlay`
//!
//! All four circuits share a cold `&ProjectCenterReadContext` whose single-pass $O(V + E)$
//! `IndexedProjectTopology` is memoized once via `OnceLock`, eliminating multi-pass full-table
//! clones and scans across `Overview`, `Board`, `Members`, and `Graph`.

use std::sync::Arc;
pub mod project_center_op;
pub mod s11_graph_semantic_plan;

use ha_types::circuit_ops::{when, on_some, mux2_lazy, mux_opt_lazy};

use crate::shared_chips::{
    shared_actor_role_identity, shared_evaluate_review_receipt, shared_task_card_summary,
    shared_task_lifecycle_flags,
};
use crate::dag_sched_op::evaluate_dependency_wait_edge_in_scope;
use crate::fsm::{lookup_dispatch_purpose_policy, EnabledOp, TaskOp};
use crate::subjects::s11_projection::s11_dead_upstream_audit_projection;
use crate::project_center_op::{
    compute_graph_critical_path,
    evaluate_graph_critical_node_weight, evaluate_graph_edge_visual_kind,
    evaluate_graph_local_dep_status, evaluate_graph_socket_state,
    evaluate_graph_tree_global_status, evaluate_member_business_status,
    evaluate_member_runtime_status, evaluate_overview_priority_tier, evaluate_project_goal_stage,
    evaluate_failed_task_overview_visibility, evaluate_task_needs_attention,
    evaluate_task_upstream_deps_shared, evaluate_urgent_action_guidance, has_terminated_ancestor,
    resolve_graph_semantic_role, task_has_ever_run, FailedTaskOverviewVisibility,
    FailedTaskOverviewVisibilityFacts, GraphCriticalEdgeInput, GraphCriticalNodeInput,
    GraphEdgeVisualFacts, GraphLocalDepStatusFacts, GraphSocketStateFacts,
    GraphTreeGlobalStatusFacts, MemberBusinessStatus, MemberBusinessStatusFacts,
    MemberRuntimeStatus, MemberRuntimeStatusFacts, OverviewPriorityTier, OverviewPriorityTierFacts,
    ProjectGoalStageFacts, TaskNeedsAttentionFacts,
    TaskNeedsAttentionKind, UrgentHandlerKind, UrgentItemKind,
};
pub use crate::project_center_op::ProjectCenterBoardColumn;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    is_global_project, AgentRuntimeStatus, ApprovalKind, ConsoleAgentRole,
    DeadUpstreamAuditProjectionContext, DeadUpstreamAuditProjectionRequest, DeliveryOutcome,
    DesignSession, DesignSessionStatus, PlanStepStatus, SubagentRole, TaskSnapshot, TaskStage,
    TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::OnceLock;


/// Strip noisy machine-generated wake/dispatch wrappers and trailing error code tags
/// for clean UI scanning, keeping original `title` untouched for technical inspection.
pub fn clean_display_title(raw: &str) -> String {
    let original = raw.trim();
    let Some(()) = (!(original.is_empty())).then_some(()) else { return String::new(); };
    let mut s = original;
    loop {
        let trimmed = s.trim_start();
        let next = trimmed
            .strip_prefix("收到消息唤醒：")
            .or_else(|| trimmed.strip_prefix("收到消息唤醒:"))
            .or_else(|| trimmed.strip_prefix("[派发协助]"))
            .or_else(|| trimmed.strip_prefix("【派发协助】"));
        let Some(rest) = next else {
            s = trimmed;
            break;
        };
        s = rest.trim_start();
    }
    let s = s.trim();
    let without_err = mux2_lazy(
        s.ends_with('）'),
        || mux_opt_lazy(s.rfind("（HA-ERR-"), |pos| s[..pos].trim_end(), || s),
        || {
            mux2_lazy(
                s.ends_with(')'),
                || mux_opt_lazy(s.rfind("(HA-ERR-"), |pos| s[..pos].trim_end(), || s),
                || s,
            )
        },
    );
    let stripped_inline = without_err
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let clean_md = stripped_inline
        .trim_start_matches(|c: char| matches!(c, '*' | '_' | '#') || c.is_whitespace())
        .trim_end_matches(|c: char| matches!(c, '*' | '_') || c.is_whitespace())
        .trim_end_matches(['：', ':'])
        .trim();
    mux2_lazy(clean_md.is_empty(), || { original.to_string() }, || { clean_md.to_string() })
}

fn role_display_name(role_code: &str) -> &'static str {
    let mut label = "";
    when(role_code == "ceo", || label = "CEO");
    when(role_code == "explicit", || label = "交互 Agent");
    when(role_code == "implicit", || label = "后台编排");
    when(role_code == "worker", || label = "Worker");
    when(role_code == "reviewer", || label = "Reviewer");
    when(role_code == "auditor", || label = "Auditor");
    when(role_code == "patrol", || label = "Patrol");
    when(role_code == "memory", || label = "记忆 Agent");
    when(role_code == "user", || label = "用户");
    when(role_code == "system", || label = "系统");
    label
}

fn role_code_for_actor(actor_key: &str, subagent_role: Option<SubagentRole>) -> &'static str {
    let trimmed = actor_key.trim();
    let is_user = subagent_role.is_none() && trimmed == "user";
    let Some(()) = (!is_user).then_some(()) else {
        return "user";
    };
    let is_system = subagent_role.is_none() && trimmed.starts_with("system:");
    let Some(()) = (!is_system).then_some(()) else {
        return "system";
    };
    let id = shared_actor_role_identity(trimmed, subagent_role, false);
    let mut code = ConsoleAgentRole::from_agent_key(trimmed).as_str();
    when(id.is_implicit, || code = "implicit");
    when(id.is_explicit, || code = "explicit");
    when(id.is_ceo, || code = "ceo");
    when(matches!(subagent_role, Some(SubagentRole::TechMaster)), || {
        code = "tech_master";
    });
    when(matches!(subagent_role, Some(SubagentRole::Auditor)), || {
        code = "auditor";
    });
    when(id.is_reviewer, || code = "reviewer");
    when(id.is_worker, || code = "worker");
    code
}

fn extract_non_global_project_from_actor(key: &str) -> Option<&str> {
    let (prefix, _) = key.trim().split_once(':')?;
    mux2_lazy(prefix.is_empty() || prefix == "user" || prefix == "system" || is_global_project(prefix), || { None }, || { Some(prefix) })
}

struct TaskSourceAttribution {
    source_machine: String,
    source_project_id: String,
    source_project_name: String,
    source_role: &'static str,
    source_actor_label: String,
}

fn resolve_project_display_name(ctx: &ProjectCenterReadContext, pid: &str) -> String {
    let mut mapped = None;
    on_some(ctx.project_names_by_id.get(pid), |name| {
        when(!name.trim().is_empty(), || mapped = Some(name.clone()));
    });
    mapped.unwrap_or_else(|| {
        mux2_lazy(
            pid == ctx.project_id && !ctx.project_name.trim().is_empty(),
            || ctx.project_name.clone(),
            || {
                mux2_lazy(
                    is_global_project(pid),
                    || "全局 (CEO)".to_string(),
                    || pid.to_string(),
                )
            },
        )
    })
}

fn format_source_actor_label(project_id: &str, project_name: &str, role_code: &str) -> String {
    let role_zh = role_display_name(role_code);
    let Some(()) = (!(is_global_project(project_id) && role_code == "ceo")).then_some(()) else { return "全局 · CEO".to_string(); };
    mux2_lazy(role_zh.is_empty(), || { project_name.to_string() }, || { format!("{project_name} · {role_zh}") })
}

fn resolve_task_hierarchy_titles(
    ctx: &ProjectCenterReadContext,
    s: &TaskSnapshot,
) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let parent_id = s
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != s.task_id)
        .map(ToString::to_string);
    let parent_title = parent_id.as_deref().and_then(|pid| {
        ctx.snaps_by_id
            .get(pid)
            .map(|p| clean_display_title(&p.title))
            .filter(|t| !t.is_empty())
    });

    let mut cur_id = s.task_id.as_str();
    let mut visited: HashSet<&str> = HashSet::from([cur_id]);
    while let Some(next_pid) = ctx
        .snaps_by_id
        .get(cur_id)
        .and_then(|n| n.parent_task_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let Some(()) = visited.insert(next_pid).then_some(()) else {
            break;
        };
        cur_id = next_pid;
    }
    let effective_root_id = (cur_id != s.task_id).then(|| cur_id.to_string());
    let root_title = effective_root_id.as_deref().and_then(|rid| {
        ctx.snaps_by_id
            .get(rid)
            .map(|r| clean_display_title(&r.title))
            .filter(|t| !t.is_empty())
    });
    (effective_root_id, root_title, parent_id, parent_title)
}

fn format_actor_key_display(
    ctx: &ProjectCenterReadContext,
    actor_key: &str,
    fallback_attr: &TaskSourceAttribution,
) -> String {
    let trimmed = actor_key.trim();
    let Some(()) = (!(trimmed.is_empty())).then_some(()) else { return fallback_attr.source_actor_label.clone(); };
    let proj_id = extract_non_global_project_from_actor(trimmed)
        .unwrap_or(fallback_attr.source_project_id.as_str());
    let proj_name = mux2_lazy(proj_id == fallback_attr.source_project_id, || { fallback_attr.source_project_name.clone() }, || { resolve_project_display_name(ctx, proj_id) });
    let role_code = role_code_for_actor(trimmed, None);
    format_source_actor_label(proj_id, &proj_name, role_code)
}

fn resolve_task_source_attribution(
    ctx: &ProjectCenterReadContext,
    snap: &TaskSnapshot,
    preferred_actor: Option<&str>,
) -> TaskSourceAttribution {
    let raw_pid = snap.project_id.as_deref().map(str::trim).unwrap_or("");
    let mut source_project_id = mux2_lazy(!raw_pid.is_empty() && !is_global_project(raw_pid), || { raw_pid.to_string() }, || { crate::shared_chips::actor_project_attribution_chip()
            .run(
                &crate::shared_chips::SharedChipPolicyTable,
                crate::shared_chips::ActorProjectAttributionRequest {
                    keys: vec![
                        preferred_actor,
                        snap.creator_id.as_deref(),
                        snap.manager_id.as_deref(),
                        snap.current_owner.as_deref(),
                        snap.agent_key.as_deref(),
                    ],
                },
            )
            .ok()
            .flatten()
            .unwrap_or_else(|| raw_pid.to_string()) });
    when(source_project_id.trim().is_empty(), || { source_project_id = ctx.project_id.clone(); });
    let source_project_name = resolve_project_display_name(ctx, &source_project_id);
    let matches_source_proj = |key: &str| -> bool {
        extract_non_global_project_from_actor(key) == Some(source_project_id.as_str())
    };
    let actor_key = mux2_lazy(!is_global_project(&source_project_id)
        && preferred_actor.is_some_and(|k| !matches_source_proj(k)), || { snap.creator_id
            .as_deref()
            .filter(|k| matches_source_proj(k))
            .or_else(|| snap.manager_id.as_deref().filter(|k| matches_source_proj(k)))
            .or_else(|| snap.current_owner.as_deref().filter(|k| matches_source_proj(k)))
            .or_else(|| snap.agent_key.as_deref().filter(|k| matches_source_proj(k)))
            .or(preferred_actor)
            .unwrap_or("") }, || { preferred_actor
            .or(snap.current_owner.as_deref())
            .or(snap.agent_key.as_deref())
            .or(snap.creator_id.as_deref())
            .or(snap.manager_id.as_deref())
            .unwrap_or("") });
    let source_role = mux2_lazy(preferred_actor.is_some() && actor_key == preferred_actor.unwrap_or(""), || { role_code_for_actor(actor_key, None) }, || { role_code_for_actor(actor_key, snap.subagent_role) });
    let source_actor_label =
        format_source_actor_label(&source_project_id, &source_project_name, source_role);
    let source_machine = mux2_lazy(ctx.local_node_id.trim().is_empty(), || { "本机".to_string() }, || { ctx.local_node_id.clone() });
    TaskSourceAttribution {
        source_machine,
        source_project_id,
        source_project_name,
        source_role,
        source_actor_label,
    }
}

pub fn build_activity_feed(snap: &TaskSnapshot) -> Vec<Value> {
    let mut feed: Vec<Value> = Vec::new();
    when(!snap.created_at.trim().is_empty(), || { feed.push(json!({
            "ts": snap.created_at,
            "kind": "created",
            "label": "任务创建",
            "summary": snap.title,
        })); });
    for ckpt in snap.checkpoints.iter().rev().take(5).rev() {
        feed.push(json!({
            "ts": ckpt.created_at,
            "kind": "checkpoint",
            "label": mux2_lazy(ckpt.outcome == "succeeded", || { "阶段提交" }, || { "阶段记录" }),
            "summary": ckpt.summary.chars().take(180).collect::<String>(),
        }));
    }
    when(snap.checkpoints.is_empty(), || { on_some(snap.checkpoint.as_ref(), |ckpt| { feed.push(json!({
                "ts": ckpt.created_at,
                "kind": "checkpoint",
                "label": mux2_lazy(ckpt.outcome == "succeeded", || { "阶段提交" }, || { "阶段记录" }),
                "summary": ckpt.summary.chars().take(180).collect::<String>(),
            })); }); });
    for rec in snap.review_receipts.iter().rev().take(3).rev() {
        feed.push(json!({
            "ts": rec.issued_at,
            "kind": "review",
            "label": mux2_lazy(shared_evaluate_review_receipt(rec, &snap.task_id, snap.delivery_version).is_approved_verdict, || { "审查通过" }, || { "审查打回" }),
            "summary": rec.summary.chars().take(180).collect::<String>(),
        }));
    }
    on_some(snap
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty()), |note| { feed.push(json!({
            "ts": snap.updated_at,
            "kind": "progress",
            "label": "最新进展",
            "summary": note.chars().take(180).collect::<String>(),
        })); });
    when(feed.len() > 10, || { feed = feed.split_off(feed.len() - 10); });
    feed
}

// ---------------------------------------------------------------------------
// 2. Cold Context, Single-Pass Topology Memo & Compact Hot Input Ports
// ---------------------------------------------------------------------------

/// One project task enriched with pure effective status and runtime statistics.
#[derive(Debug, Clone)]
pub struct ProjectCenterTaskEntry {
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
    pub waiting_on_timer: bool,
    pub waiting_on_managed_exec: bool,
    pub running_managed_exec_count: usize,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub total_tokens: u64,
    pub live_stats: ha_types::TaskLiveStats,
    pub last_step_label: Option<String>,
    pub last_activity_at: String,
    pub available_operations: Vec<EnabledOp<TaskOp>>,
    pub awaits_review: bool,
    pub center_column: ProjectCenterBoardColumn,
    pub inference_paused: bool,
    pub approver_live: Option<bool>,
    pub approver_paused: bool,
}

impl ProjectCenterTaskEntry {
    pub fn effective_last_activity_at(&self) -> &str {
        let la = self.last_activity_at.trim();
        mux2_lazy(la.is_empty(), || { self.snapshot.updated_at.as_str() }, || { la })
    }

    pub fn current_progress(&self) -> String {
        let s = &self.snapshot;
        let mut from_step = None;
        on_some(
            s.plan_steps
                .iter()
                .find(|st| st.status == PlanStepStatus::InProgress),
            |step| {
                when(!step.title.trim().is_empty(), || {
                    from_step = Some(step.title.trim().to_string());
                });
            },
        );
        from_step
            .or_else(|| {
                s.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                self.last_step_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                s.checkpoint.as_ref().and_then(|ckpt| {
                    let sum = ckpt.summary.trim();
                    (!sum.is_empty()).then(|| sum.chars().take(140).collect())
                })
            })
            .unwrap_or_else(|| self.semantic_stage.clone())
    }
}

#[derive(Debug, Clone)]
pub struct ComputedProjectTaskFacts {
    pub board_col: ProjectCenterBoardColumn,
    pub business_status: MemberBusinessStatus,
    pub runtime_status: MemberRuntimeStatus,
    pub waiting_reason: Option<String>,
    pub dead_producer: bool,
    pub recovery_owner: Option<String>,
    pub report_path: Option<String>,
}

/// Deterministic single-pass $O(V + E)$ project task topology shared across all S11 chips.
#[derive(Debug, Clone)]
pub struct IndexedProjectTopology {
    pub index_by_id: HashMap<String, usize>,
    pub children_by_parent: HashMap<String, Vec<String>>,
    pub dependents_by_dep: HashMap<String, Vec<String>>,
    pub computed: HashMap<String, ComputedProjectTaskFacts>,
    pub dep_edges_meta: HashMap<(String, String), (bool, Option<String>)>,
    pub root_indices: Vec<usize>,
    pub active_root_indices: Vec<usize>,
    pub historical_root_indices: Vec<usize>,
    pub leader_by_root: HashMap<String, (String, bool)>,
    pub leaders_json: Vec<Value>,
    pub scoped_ids: HashSet<String>,
    pub scoped_indices: Vec<usize>,
}

/// Cold read-only context shared across `S11ProjectOverview`, `S11MemberDualStatus`,
/// and `S11ExecutionGraph` (`&C`).
#[derive(Debug)]
pub struct ProjectCenterReadContext {
    pub project_id: String,
    pub project_name: String,
    pub default_explicit: String,
    pub default_implicit: String,
    pub viewer_agent_key: String,
    pub root_filter: Option<String>,
    pub boot_check: bool,
    pub history_limit: usize,
    pub history_offset: usize,
    pub done_limit: usize,
    pub done_offset: usize,
    pub deliverables_limit: usize,
    pub active_set: HashSet<String>,
    pub agent_live_map: HashMap<String, bool>,
    pub tasks: Vec<ProjectCenterTaskEntry>,
    pub snaps_by_id: HashMap<String, Arc<TaskSnapshot>>,
    pub design_sessions: Vec<DesignSession>,
    pub requirements_goal_probe: Option<(String, String)>,
    pub deliverables_by_task_id: HashMap<String, (Option<String>, bool)>,
    pub local_node_id: String,
    pub project_names_by_id: HashMap<String, String>,
    pub cluster_nodes: Vec<Value>,
    pub total_managed_projects: usize,
    topology_memo: OnceLock<IndexedProjectTopology>,
}

/// Inputs for building a `ProjectCenterReadContext` snapshot.
pub struct ProjectCenterReadContextInput {
    pub project_id: String,
    pub project_name: String,
    pub viewer_agent_key: String,
    pub root_filter: Option<String>,
    pub boot_check: bool,
    pub history_limit: usize,
    pub history_offset: usize,
    pub done_limit: usize,
    pub done_offset: usize,
    pub deliverables_limit: usize,
    pub active_set: HashSet<String>,
    pub agent_live_map: HashMap<String, bool>,
    pub tasks: Vec<ProjectCenterTaskEntry>,
    pub design_sessions: Vec<DesignSession>,
    pub requirements_goal_probe: Option<(String, String)>,
}

impl ProjectCenterReadContext {
    pub fn new(input: ProjectCenterReadContextInput) -> Self {
        let ProjectCenterReadContextInput {
            project_id,
            project_name,
            viewer_agent_key,
            root_filter,
            boot_check,
            history_limit,
            history_offset,
            done_limit,
            done_offset,
            deliverables_limit,
            active_set,
            agent_live_map,
            tasks,
            design_sessions,
            requirements_goal_probe,
        } = input;
        let default_explicit = mux2_lazy(
            is_global_project(&project_id),
            || DEFAULT_CEO_AGENT_KEY.to_string(),
            || ha_types::default_explicit_agent_for_project(&project_id),
        );
        let default_implicit = mux2_lazy(
            is_global_project(&project_id),
            || DEFAULT_CEO_AGENT_KEY.to_string(),
            || ha_types::default_implicit_agent_for_project(&project_id),
        );
        let snaps_by_id: HashMap<String, Arc<TaskSnapshot>> = tasks
            .iter()
            .map(|t| (t.snapshot.task_id.clone(), Arc::new(t.snapshot.clone())))
            .collect();
        Self {
            project_id,
            project_name,
            default_explicit,
            default_implicit,
            viewer_agent_key,
            root_filter,
            boot_check,
            history_limit,
            history_offset,
            done_limit,
            done_offset,
            deliverables_limit,
            active_set,
            agent_live_map,
            tasks,
            snaps_by_id,
            design_sessions,
            requirements_goal_probe,
            deliverables_by_task_id: HashMap::new(),
            local_node_id: "local".to_string(),
            project_names_by_id: HashMap::new(),
            cluster_nodes: Vec::new(),
            total_managed_projects: 1,
            topology_memo: OnceLock::new(),
        }
    }

    pub fn with_scope_metadata(
        mut self,
        local_node_id: String,
        project_names_by_id: HashMap<String, String>,
        cluster_nodes: Vec<Value>,
        total_managed_projects: usize,
    ) -> Self {
        self.local_node_id = local_node_id;
        self.project_names_by_id = project_names_by_id;
        self.cluster_nodes = cluster_nodes;
        self.total_managed_projects = total_managed_projects.max(1);
        self
    }

    pub fn indexed_topology(&self) -> &IndexedProjectTopology {
        self.topology_memo
            .get_or_init(|| build_indexed_project_topology(self))
    }

    /// Purely computes the exact subset of `(task_id, report_path)` entries whose deliverable
    /// body is visible on the requested page (`recentDeliverables` and/or `Board` columns),
    /// avoiding disk/journal deliverable probes on off-page or unrequested sections.
    pub fn visible_deliverable_targets(
        &self,
        need_overview: bool,
        need_board: bool,
    ) -> Vec<(String, Option<String>)> {
        let Some(()) = (!(!need_overview && !need_board)).then_some(()) else { return Vec::new(); };
        let topo = self.indexed_topology();
        let mut wanted: HashMap<String, Option<String>> = HashMap::new();

        when(need_overview, || { let mut candidates: Vec<&ProjectCenterTaskEntry> = self
                .tasks
                .iter()
                .filter(|pt| {
                    pt.snapshot.status == TaskStatus::Succeeded
                        || pt.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered)
                })
                .collect();
            candidates.sort_by(|a, b| {
                let a_ver =
                    a.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered);
                let b_ver =
                    b.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered);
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
            for pt in candidates.into_iter().take(self.deliverables_limit) {
                let rp = topo
                    .computed
                    .get(&pt.snapshot.task_id)
                    .and_then(|c| c.report_path.clone());
                wanted.insert(pt.snapshot.task_id.clone(), rp);
            } });

        when(need_board, || { let mut done_entries: Vec<&ProjectCenterTaskEntry> = Vec::new();
            for &idx in &topo.scoped_indices {
                let pt = &self.tasks[idx];
                let cf = &topo.computed[&pt.snapshot.task_id];
                mux2_lazy(cf.board_col == ProjectCenterBoardColumn::Done, || { done_entries.push(pt); }, || { wanted.insert(pt.snapshot.task_id.clone(), cf.report_path.clone()); });
            }
            done_entries.sort_by(|a, b| {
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
            for pt in done_entries
                .into_iter()
                .skip(self.done_offset)
                .take(self.done_limit)
            {
                let rp = topo
                    .computed
                    .get(&pt.snapshot.task_id)
                    .and_then(|c| c.report_path.clone());
                wanted.insert(pt.snapshot.task_id.clone(), rp);
            } });

        wanted.into_iter().collect()
    }
}

fn is_unfinished_task(s: &TaskSnapshot) -> bool {
    s.stage != Some(TaskStage::Closed) && !shared_task_lifecycle_flags(s.status).is_terminal
}

fn collect_subtree_ids_from_map(
    start_id: &str,
    index_by_id: &HashMap<String, usize>,
    children_by_parent: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut visited: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    let mut q: VecDeque<String> = VecDeque::new();
    when(index_by_id.contains_key(start_id), || { visited.insert(start_id.to_string());
        q.push_back(start_id.to_string()); });
    while let Some(cur) = q.pop_front() {
        on_some(children_by_parent.get(&cur), |kids| { for kid in kids {
                when(visited.insert(kid.clone()), || { q.push_back(kid.clone()); });
            } });
        order.push(cur);
    }
    order
}

fn latest_report_path_in_context(
    snap: &TaskSnapshot,
    children_by_parent: &HashMap<String, Vec<String>>,
    index_by_id: &HashMap<String, usize>,
    tasks: &[ProjectCenterTaskEntry],
) -> Option<String> {
    let direct = snap
        .review_receipts
        .iter()
        .rev()
        .find_map(|r| {
            r.report_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
    let child = children_by_parent
        .get(&snap.task_id)
        .and_then(|kids| {
            kids.iter().find_map(|kid_id| {
                let &idx = index_by_id.get(kid_id)?;
                tasks[idx]
                    .snapshot
                    .review_receipts
                    .iter()
                    .rev()
                    .find_map(|r| {
                        r.report_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
            })
        });
    direct.or(child)
}

fn resolve_leader_in_context(
    root: &TaskSnapshot,
    default_explicit: &str,
    children_by_parent: &HashMap<String, Vec<String>>,
    index_by_id: &HashMap<String, usize>,
    tasks: &[ProjectCenterTaskEntry],
) -> String {
    let explicit = root
        .leader_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let root_owner = root
        .current_owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "user")
        .or_else(|| {
            root.agent_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "user")
        })
        .unwrap_or(default_explicit);
    let root_id = shared_actor_role_identity(root_owner, None, false);
    let delegated = (root_id.is_explicit || root_id.is_ceo)
        .then(|| children_by_parent.get(&root.task_id))
        .flatten()
        .and_then(|kids| {
            kids.iter().find_map(|kid_id| {
                let &idx = index_by_id.get(kid_id)?;
                let kid = &tasks[idx].snapshot;
                let kid_key = kid
                    .agent_key
                    .as_deref()
                    .or(kid.current_owner.as_deref())
                    .unwrap_or("");
                shared_actor_role_identity(kid_key, None, false)
                    .is_implicit
                    .then(|| kid_key.to_string())
            })
        });
    explicit.or(delegated).unwrap_or_else(|| root_owner.to_string())
}

fn build_indexed_project_topology(ctx: &ProjectCenterReadContext) -> IndexedProjectTopology {
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(ctx.tasks.len());
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    let mut dependents_by_dep: HashMap<String, Vec<String>> = HashMap::new();

    for (idx, pt) in ctx.tasks.iter().enumerate() {
        let tid = &pt.snapshot.task_id;
        index_by_id.insert(tid.clone(), idx);
        on_some(pt
            .snapshot
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()), |parent_id| { children_by_parent
                .entry(parent_id.to_string())
                .or_default()
                .push(tid.clone()); });
        for dep in &pt.snapshot.depends_on {
            dependents_by_dep
                .entry(dep.clone())
                .or_default()
                .push(tid.clone());
        }
    }

    let mut computed: HashMap<String, ComputedProjectTaskFacts> =
        HashMap::with_capacity(ctx.tasks.len());
    let mut dep_edges_meta: HashMap<(String, String), (bool, Option<String>)> = HashMap::new();

    for pt in &ctx.tasks {
        let s = &pt.snapshot;
        let tid = &s.task_id;
        let kids = children_by_parent.get(tid);
        let has_live_reviewer_child = kids.is_some_and(|list| {
            list.iter().any(|kid_id| {
                index_by_id.get(kid_id).is_some_and(|&kidx| {
                    let ks = &ctx.tasks[kidx].snapshot;
                    ks.subagent_role == Some(SubagentRole::Reviewer) && is_unfinished_task(ks)
                })
            })
        });
        let has_live_non_reviewer_child = kids.is_some_and(|list| {
            list.iter().any(|kid_id| {
                index_by_id.get(kid_id).is_some_and(|&kidx| {
                    let ks = &ctx.tasks[kidx].snapshot;
                    ks.subagent_role != Some(SubagentRole::Reviewer) && is_unfinished_task(ks)
                })
            })
        });

        let eval = evaluate_task_upstream_deps_shared(
            s,
            &ctx.snaps_by_id,
            has_live_non_reviewer_child,
            ctx.boot_check,
        );
        let has_unsatisfied_dep = eval.has_unsatisfied_dep;
        let mut waiting_reason = eval.waiting_reason;
        let dead_producer = eval.dead_producer;
        let recovery_owner = eval.recovery_owner;
        for (dep_id, sat, reason_str) in eval.edge_meta {
            when(s.depends_on.iter().any(|d| d == &dep_id), || { dep_edges_meta.insert((dep_id, tid.clone()), (sat, reason_str)); });
        }

        when(waiting_reason.is_none(), || { waiting_reason = overview::resolve_fallback_waiting_reason(
                s,
                has_live_reviewer_child,
                has_live_non_reviewer_child,
            ); });

        let is_closed = s.stage == Some(TaskStage::Closed);
        let board_col = pt.center_column;
        let business_status = evaluate_member_business_status(MemberBusinessStatusFacts {
            has_task: true,
            is_closed,
            status: s.status,
            has_unsatisfied_dependency: has_unsatisfied_dep,
            awaits_review: pt.awaits_review,
            has_error: s.error.is_some(),
        })
        .expect("MEMBER_BUSINESS_STATUS_TABLE covers every task state");

        let owner_key = s
            .current_owner
            .as_deref()
            .or(s.agent_key.as_deref())
            .unwrap_or("");
        let agent_offline = ctx
            .agent_live_map
            .get(owner_key)
            .copied()
            .map(|live| !live)
            .unwrap_or(false);
        let runtime_status = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
            agent_offline,
            in_active_pool: ctx.active_set.contains(tid),
            has_ever_run: task_has_ever_run(s),
        })
        .expect("MEMBER_RUNTIME_STATUS_TABLE covers every runtime state");
        let report_path =
            latest_report_path_in_context(s, &children_by_parent, &index_by_id, &ctx.tasks);

        computed.insert(
            tid.clone(),
            ComputedProjectTaskFacts {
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

    let mut root_indices: Vec<usize> = ctx
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, pt)| {
            pt.snapshot
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| !index_by_id.contains_key(p))
                .unwrap_or(true)
        })
        .map(|(i, _)| i)
        .collect();

    let mut root_active_flag: HashMap<String, bool> = HashMap::with_capacity(root_indices.len());
    for &ridx in &root_indices {
        let rid = &ctx.tasks[ridx].snapshot.task_id;
        let active = collect_subtree_ids_from_map(rid, &index_by_id, &children_by_parent)
            .into_iter()
            .any(|nid| {
                index_by_id
                    .get(&nid)
                    .is_some_and(|&nidx| is_unfinished_task(&ctx.tasks[nidx].snapshot))
            });
        root_active_flag.insert(rid.clone(), active);
    }

    root_indices.sort_by(|&ia, &ib| {
        let sa = &ctx.tasks[ia].snapshot;
        let sb = &ctx.tasks[ib].snapshot;
        let a_act = root_active_flag.get(&sa.task_id).copied().unwrap_or(false);
        let b_act = root_active_flag.get(&sb.task_id).copied().unwrap_or(false);
        b_act
            .cmp(&a_act)
            .then_with(|| sb.updated_at.cmp(&sa.updated_at))
            .then_with(|| sa.task_id.cmp(&sb.task_id))
    });

    let mut active_root_indices = Vec::new();
    let mut historical_root_indices = Vec::new();
    let mut leader_by_root = HashMap::with_capacity(root_indices.len());
    let mut leaders_json = Vec::with_capacity(root_indices.len());

    for &ridx in &root_indices {
        let rsnap = &ctx.tasks[ridx].snapshot;
        let is_act = root_active_flag
            .get(&rsnap.task_id)
            .copied()
            .unwrap_or(false);
        mux2_lazy(is_act, || { active_root_indices.push(ridx); }, || { historical_root_indices.push(ridx); });
        let leader = resolve_leader_in_context(
            rsnap,
            &ctx.default_explicit,
            &children_by_parent,
            &index_by_id,
            &ctx.tasks,
        );
        leader_by_root.insert(rsnap.task_id.clone(), (leader.clone(), is_act));
        leaders_json.push(json!({
            "rootTaskId": rsnap.task_id,
            "title": rsnap.title,
            "leader": leader,
            "isActive": is_act,
        }));
    }

    let scoped_ids: HashSet<String> = ctx.root_filter.as_ref().map_or_else(
        || {
            ctx.tasks
                .iter()
                .map(|pt| pt.snapshot.task_id.clone())
                .collect()
        },
        |rid| {
            collect_subtree_ids_from_map(rid, &index_by_id, &children_by_parent)
                .into_iter()
                .collect()
        },
    );
    let scoped_indices: Vec<usize> = ctx
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, pt)| scoped_ids.contains(&pt.snapshot.task_id))
        .map(|(i, _)| i)
        .collect();

    IndexedProjectTopology {
        index_by_id,
        children_by_parent,
        dependents_by_dep,
        computed,
        dep_edges_meta,
        root_indices,
        active_root_indices,
        historical_root_indices,
        leader_by_root,
        leaders_json,
        scoped_ids,
        scoped_indices,
    }
}

mod board;
mod graph;
mod members;
mod overview;

pub use board::*;
pub use graph::*;
pub use members::*;
pub use overview::*;

