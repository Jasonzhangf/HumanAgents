//! S11 Project Center Read-Model `CompositeChip` Circuits (`S11_PROJECTION`).
//!
//! Pure, zero-async, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` pipelines
//! replacing the 2,046-line procedural `project_center_data` assembly in `ha-runtime`:
//! 1. `S11ProjectOverview`: `IndexProjectTaskTopology -> AdjudicateOverviewAndDeliverables`
//! 2. `S11MemberDualStatus`: `AggregateManagementMemberLoad -> RankExecutionMemberDualStatus`
//! 3. `S11ExecutionGraph`: `SynthesizeDecompositionAndDepEdges -> ComputeCriticalPathAndAuditOverlay`
//!
//! All three circuits share a cold `&ProjectCenterReadContext` whose single-pass $O(V + E)$
//! `IndexedProjectTopology` is memoized once via `OnceLock`, eliminating multi-pass full-table
//! clones and scans across `Overview`, `Board`, `Members`, and `Graph`.

use crate::shared_chips::{shared_actor_role_identity, shared_task_lifecycle_flags};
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
    ProjectCenterBoardColumn, ProjectGoalStageFacts, TaskNeedsAttentionFacts,
    TaskNeedsAttentionKind, UrgentHandlerKind, UrgentItemKind,
};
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

pub fn role_label_for_task(snap: &TaskSnapshot) -> &'static str {
    let key = snap
        .current_owner
        .as_deref()
        .or(snap.agent_key.as_deref())
        .unwrap_or("");
    let id = shared_actor_role_identity(key, snap.subagent_role, snap.is_design_member());
    if id.is_worker {
        "worker"
    } else if id.is_reviewer {
        "reviewer"
    } else if matches!(snap.subagent_role, Some(SubagentRole::Auditor)) {
        "auditor"
    } else if id.is_ceo {
        "ceo"
    } else if id.is_explicit {
        "explicit"
    } else if id.is_implicit {
        "implicit"
    } else {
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

/// Strip noisy machine-generated wake/dispatch wrappers and trailing error code tags
/// for clean UI scanning, keeping original `title` untouched for technical inspection.
pub fn clean_display_title(raw: &str) -> String {
    let original = raw.trim();
    if original.is_empty() {
        return String::new();
    }
    let mut s = original;
    loop {
        let trimmed = s.trim_start();
        let next = trimmed
            .strip_prefix("收到消息唤醒：")
            .or_else(|| trimmed.strip_prefix("收到消息唤醒:"))
            .or_else(|| trimmed.strip_prefix("[派发协助]"))
            .or_else(|| trimmed.strip_prefix("【派发协助】"));
        match next {
            Some(rest) => s = rest.trim_start(),
            None => {
                s = trimmed;
                break;
            }
        }
    }
    let s = s.trim();
    let without_err = if s.ends_with('）') {
        if let Some(pos) = s.rfind("（HA-ERR-") {
            s[..pos].trim_end()
        } else {
            s
        }
    } else if s.ends_with(')') {
        if let Some(pos) = s.rfind("(HA-ERR-") {
            s[..pos].trim_end()
        } else {
            s
        }
    } else {
        s
    };
    let stripped_inline = without_err
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let clean_md = stripped_inline
        .trim_start_matches(|c: char| matches!(c, '*' | '_' | '#') || c.is_whitespace())
        .trim_end_matches(|c: char| matches!(c, '*' | '_') || c.is_whitespace())
        .trim_end_matches(['：', ':'])
        .trim();
    if clean_md.is_empty() {
        original.to_string()
    } else {
        clean_md.to_string()
    }
}

fn role_display_name(role_code: &str) -> &'static str {
    match role_code {
        "ceo" => "CEO",
        "explicit" => "交互 Agent",
        "implicit" => "隐式 Agent",
        "worker" => "Worker",
        "reviewer" => "Reviewer",
        "auditor" => "Auditor",
        "patrol" => "Patrol",
        "memory" => "记忆 Agent",
        "user" => "用户",
        "system" => "系统",
        _ => "",
    }
}

fn role_code_for_actor(actor_key: &str, subagent_role: Option<SubagentRole>) -> &'static str {
    let trimmed = actor_key.trim();
    if subagent_role.is_none() {
        if trimmed == "user" {
            return "user";
        } else if trimmed.starts_with("system:") {
            return "system";
        }
    }
    let id = shared_actor_role_identity(trimmed, subagent_role, false);
    if id.is_worker {
        "worker"
    } else if id.is_reviewer {
        "reviewer"
    } else if matches!(subagent_role, Some(SubagentRole::Auditor)) {
        "auditor"
    } else if id.is_ceo {
        "ceo"
    } else if id.is_explicit {
        "explicit"
    } else if id.is_implicit {
        "implicit"
    } else {
        match ConsoleAgentRole::from_agent_key(trimmed) {
            ConsoleAgentRole::Ceo => "ceo",
            ConsoleAgentRole::Explicit => "explicit",
            ConsoleAgentRole::Implicit => "implicit",
            ConsoleAgentRole::Patrol => "patrol",
            ConsoleAgentRole::Memory => "memory",
            ConsoleAgentRole::Auditor => "auditor",
        }
    }
}

fn extract_non_global_project_from_actor(key: &str) -> Option<&str> {
    let (prefix, _) = key.trim().split_once(':')?;
    if prefix.is_empty() || prefix == "user" || prefix == "system" || is_global_project(prefix) {
        None
    } else {
        Some(prefix)
    }
}

struct TaskSourceAttribution {
    source_machine: String,
    source_project_id: String,
    source_project_name: String,
    source_role: &'static str,
    source_actor_label: String,
}

fn resolve_project_display_name(ctx: &ProjectCenterReadContext, pid: &str) -> String {
    if let Some(name) = ctx.project_names_by_id.get(pid) {
        if !name.trim().is_empty() {
            return name.clone();
        }
    }
    if pid == ctx.project_id && !ctx.project_name.trim().is_empty() {
        return ctx.project_name.clone();
    }
    if is_global_project(pid) {
        "全局 (CEO)".to_string()
    } else {
        pid.to_string()
    }
}

fn format_source_actor_label(project_id: &str, project_name: &str, role_code: &str) -> String {
    let role_zh = role_display_name(role_code);
    if is_global_project(project_id) && role_code == "ceo" {
        return "全局 · CEO".to_string();
    }
    if role_zh.is_empty() {
        project_name.to_string()
    } else {
        format!("{project_name} · {role_zh}")
    }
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
        if !visited.insert(next_pid) {
            break;
        }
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
    if trimmed.is_empty() {
        return fallback_attr.source_actor_label.clone();
    }
    let proj_id = extract_non_global_project_from_actor(trimmed)
        .unwrap_or(fallback_attr.source_project_id.as_str());
    let proj_name = if proj_id == fallback_attr.source_project_id {
        fallback_attr.source_project_name.clone()
    } else {
        resolve_project_display_name(ctx, proj_id)
    };
    let role_code = role_code_for_actor(trimmed, None);
    format_source_actor_label(proj_id, &proj_name, role_code)
}

fn resolve_task_source_attribution(
    ctx: &ProjectCenterReadContext,
    snap: &TaskSnapshot,
    preferred_actor: Option<&str>,
) -> TaskSourceAttribution {
    let raw_pid = snap.project_id.as_deref().map(str::trim).unwrap_or("");
    let mut source_project_id = if !raw_pid.is_empty() && !is_global_project(raw_pid) {
        raw_pid.to_string()
    } else {
        crate::shared_chips::actor_project_attribution_chip()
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
            .unwrap_or_else(|| raw_pid.to_string())
    };
    if source_project_id.trim().is_empty() {
        source_project_id = ctx.project_id.clone();
    }
    let source_project_name = resolve_project_display_name(ctx, &source_project_id);
    let matches_source_proj = |key: &str| -> bool {
        extract_non_global_project_from_actor(key) == Some(source_project_id.as_str())
    };
    let actor_key = if !is_global_project(&source_project_id)
        && preferred_actor.is_some_and(|k| !matches_source_proj(k))
    {
        snap.creator_id
            .as_deref()
            .filter(|k| matches_source_proj(k))
            .or_else(|| snap.manager_id.as_deref().filter(|k| matches_source_proj(k)))
            .or_else(|| snap.current_owner.as_deref().filter(|k| matches_source_proj(k)))
            .or_else(|| snap.agent_key.as_deref().filter(|k| matches_source_proj(k)))
            .or(preferred_actor)
            .unwrap_or("")
    } else {
        preferred_actor
            .or(snap.current_owner.as_deref())
            .or(snap.agent_key.as_deref())
            .or(snap.creator_id.as_deref())
            .or(snap.manager_id.as_deref())
            .unwrap_or("")
    };
    let source_role = if preferred_actor.is_some() && actor_key == preferred_actor.unwrap_or("") {
        role_code_for_actor(actor_key, None)
    } else {
        role_code_for_actor(actor_key, snap.subagent_role)
    };
    let source_actor_label =
        format_source_actor_label(&source_project_id, &source_project_name, source_role);
    let source_machine = if ctx.local_node_id.trim().is_empty() {
        "本机".to_string()
    } else {
        ctx.local_node_id.clone()
    };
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
        if la.is_empty() {
            self.snapshot.updated_at.as_str()
        } else {
            la
        }
    }

    pub fn current_progress(&self) -> String {
        let s = &self.snapshot;
        if let Some(step) = s
            .plan_steps
            .iter()
            .find(|st| st.status == PlanStepStatus::InProgress)
        {
            if !step.title.trim().is_empty() {
                return step.title.trim().to_string();
            }
        }
        if let Some(note) = s.progress_note.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            return note.to_string();
        }
        if let Some(lbl) = self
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
        self.semantic_stage.clone()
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
    pub snaps_by_id: HashMap<String, TaskSnapshot>,
    pub design_sessions: Vec<DesignSession>,
    pub requirements_goal_probe: Option<(String, String)>,
    pub deliverables_by_task_id: HashMap<String, (Option<String>, bool)>,
    pub local_node_id: String,
    pub project_names_by_id: HashMap<String, String>,
    pub cluster_nodes: Vec<Value>,
    pub total_managed_projects: usize,
    topology_memo: OnceLock<IndexedProjectTopology>,
}

impl ProjectCenterReadContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        project_id: String,
        project_name: String,
        viewer_agent_key: String,
        root_filter: Option<String>,
        boot_check: bool,
        history_limit: usize,
        history_offset: usize,
        done_limit: usize,
        done_offset: usize,
        deliverables_limit: usize,
        active_set: HashSet<String>,
        agent_live_map: HashMap<String, bool>,
        tasks: Vec<ProjectCenterTaskEntry>,
        design_sessions: Vec<DesignSession>,
        requirements_goal_probe: Option<(String, String)>,
    ) -> Self {
        let default_explicit = if is_global_project(&project_id) {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            ha_types::default_explicit_agent_for_project(&project_id)
        };
        let default_implicit = if is_global_project(&project_id) {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            ha_types::default_implicit_agent_for_project(&project_id)
        };
        let snaps_by_id: HashMap<String, TaskSnapshot> = tasks
            .iter()
            .map(|t| (t.snapshot.task_id.clone(), t.snapshot.clone()))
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
        if !need_overview && !need_board {
            return Vec::new();
        }
        let topo = self.indexed_topology();
        let mut wanted: HashMap<String, Option<String>> = HashMap::new();

        if need_overview {
            let mut candidates: Vec<&ProjectCenterTaskEntry> = self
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
            }
        }

        if need_board {
            let mut done_entries: Vec<&ProjectCenterTaskEntry> = Vec::new();
            for &idx in &topo.scoped_indices {
                let pt = &self.tasks[idx];
                let cf = &topo.computed[&pt.snapshot.task_id];
                if cf.board_col == ProjectCenterBoardColumn::Done {
                    done_entries.push(pt);
                } else {
                    wanted.insert(pt.snapshot.task_id.clone(), cf.report_path.clone());
                }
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
            }
        }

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
    if index_by_id.contains_key(start_id) {
        visited.insert(start_id.to_string());
        q.push_back(start_id.to_string());
    }
    while let Some(cur) = q.pop_front() {
        if let Some(kids) = children_by_parent.get(&cur) {
            for kid in kids {
                if visited.insert(kid.clone()) {
                    q.push_back(kid.clone());
                }
            }
        }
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
    if let Some(rp) = snap.review_receipts.iter().rev().find_map(|r| {
        r.report_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) {
        return Some(rp.to_string());
    }
    if let Some(kids) = children_by_parent.get(&snap.task_id) {
        for kid_id in kids {
            if let Some(&idx) = index_by_id.get(kid_id) {
                if let Some(rp) = tasks[idx]
                    .snapshot
                    .review_receipts
                    .iter()
                    .rev()
                    .find_map(|r| {
                        r.report_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                {
                    return Some(rp.to_string());
                }
            }
        }
    }
    None
}

fn resolve_leader_in_context(
    root: &TaskSnapshot,
    default_explicit: &str,
    children_by_parent: &HashMap<String, Vec<String>>,
    index_by_id: &HashMap<String, usize>,
    tasks: &[ProjectCenterTaskEntry],
) -> String {
    if let Some(explicit_leader) = root
        .leader_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit_leader.to_string();
    }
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
    if root_id.is_explicit || root_id.is_ceo {
        if let Some(kids) = children_by_parent.get(&root.task_id) {
            for kid_id in kids {
                if let Some(&idx) = index_by_id.get(kid_id) {
                    let kid = &tasks[idx].snapshot;
                    let kid_key = kid
                        .agent_key
                        .as_deref()
                        .or(kid.current_owner.as_deref())
                        .unwrap_or("");
                    if shared_actor_role_identity(kid_key, None, false).is_implicit {
                        return kid_key.to_string();
                    }
                }
            }
        }
    }
    root_owner.to_string()
}

fn build_indexed_project_topology(ctx: &ProjectCenterReadContext) -> IndexedProjectTopology {
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(ctx.tasks.len());
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    let mut dependents_by_dep: HashMap<String, Vec<String>> = HashMap::new();

    for (idx, pt) in ctx.tasks.iter().enumerate() {
        let tid = &pt.snapshot.task_id;
        index_by_id.insert(tid.clone(), idx);
        if let Some(parent_id) = pt
            .snapshot
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            children_by_parent
                .entry(parent_id.to_string())
                .or_default()
                .push(tid.clone());
        }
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
            if s.depends_on.iter().any(|d| d == &dep_id) {
                dep_edges_meta.insert((dep_id, tid.clone()), (sat, reason_str));
            }
        }

        if waiting_reason.is_none() {
            waiting_reason = resolve_fallback_waiting_reason(
                s,
                has_live_reviewer_child,
                has_live_non_reviewer_child,
            );
        }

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
        if is_act {
            active_root_indices.push(ridx);
        } else {
            historical_root_indices.push(ridx);
        }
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

    let scoped_ids: HashSet<String> = if let Some(ref rid) = ctx.root_filter {
        collect_subtree_ids_from_map(rid, &index_by_id, &children_by_parent)
            .into_iter()
            .collect()
    } else {
        ctx.tasks
            .iter()
            .map(|pt| pt.snapshot.task_id.clone())
            .collect()
    };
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

// ---------------------------------------------------------------------------
// 3. Circuit 1 (`S11ProjectOverview`):
//    IndexProjectTaskTopology -> AdjudicateOverviewAndDeliverables
// ---------------------------------------------------------------------------

/// Compact hot input port (`2` bytes `<= 64` bytes) for `S11ProjectOverview`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectOverviewRequest {
    pub include_overview: bool,
    pub include_board: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedOverviewScope {
    pub include_overview: bool,
    pub include_board: bool,
    pub total_tasks: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectOverview {
    pub overview: Option<Value>,
    pub board: Option<Value>,
    pub leaders: Vec<Value>,
}

fn build_urgent_action_guidance_json(
    item_kind: UrgentItemKind,
    source_project_id: &str,
    source_project_name: &str,
    route_agent_key: &str,
    source_task_id: Option<&str>,
) -> Result<(String, Value), String> {
    let row = evaluate_urgent_action_guidance(item_kind)?;
    let handler_kind = row.handler_kind.as_str().to_string();
    let handler_label = match row.handler_kind {
        UrgentHandlerKind::Human => "由你处理".to_string(),
        UrgentHandlerKind::Agent => {
            if is_global_project(source_project_id) {
                "由 CEO / 隐式编排内部自动裁决".to_string()
            } else {
                format!("由 {source_project_name} · 交互 Agent / 隐式 Agent 内部自动裁决")
            }
        }
    };
    let route_target_label = match item_kind {
        UrgentItemKind::Approval => "审批收件箱".to_string(),
        UrgentItemKind::DesignPausedForHuman => format!("{source_project_name} · Design 会审"),
        UrgentItemKind::AskUser
        | UrgentItemKind::DeadUpstream
        | UrgentItemKind::PendingReview
        | UrgentItemKind::Failed => {
            if is_global_project(source_project_id) {
                "全局总控 · CEO".to_string()
            } else {
                format!("{source_project_name} · 交互 Agent")
            }
        }
    };
    let guidance = json!({
        "handlerKind": handler_kind,
        "handlerLabel": handler_label,
        "statusLabel": row.status_label,
        "expectedInput": row.expected_input,
        "routeTargetAgentKey": route_agent_key,
        "routeTargetLabel": route_target_label,
        "routeTargetTaskId": source_task_id,
        "readOnly": row.read_only,
    });
    Ok((handler_kind, guidance))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackWaitingReasonKind {
    None,
    WaitingForReviewerChild,
    WaitingForSubtaskChild,
    PendingApprovalReason,
    ErrorMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskFallbackWaitingReasonRule {
    pub is_waiting: Option<bool>,
    pub is_blocked: Option<bool>,
    pub has_live_reviewer_child: Option<bool>,
    pub has_live_non_reviewer_child: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub has_error: Option<bool>,
    pub kind: FallbackWaitingReasonKind,
}

// @table:decisions object=TaskFallbackWaitingReason module=s11_project_center
pub const TASK_FALLBACK_WAITING_REASON_TABLE: &[TaskFallbackWaitingReasonRule] = &[
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(true),
        has_live_non_reviewer_child: None,
        has_pending_approval: None,
        has_error: None,
        kind: FallbackWaitingReasonKind::WaitingForReviewerChild,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(false),
        has_live_non_reviewer_child: Some(true),
        has_pending_approval: None,
        has_error: None,
        kind: FallbackWaitingReasonKind::WaitingForSubtaskChild,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(true),
        is_blocked: None,
        has_live_reviewer_child: Some(false),
        has_live_non_reviewer_child: Some(false),
        has_pending_approval: Some(true),
        has_error: None,
        kind: FallbackWaitingReasonKind::PendingApprovalReason,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(false),
        is_blocked: Some(true),
        has_live_reviewer_child: None,
        has_live_non_reviewer_child: None,
        has_pending_approval: Some(true),
        has_error: None,
        kind: FallbackWaitingReasonKind::PendingApprovalReason,
    },
    TaskFallbackWaitingReasonRule {
        is_waiting: Some(false),
        is_blocked: Some(true),
        has_live_reviewer_child: None,
        has_live_non_reviewer_child: None,
        has_pending_approval: Some(false),
        has_error: Some(true),
        kind: FallbackWaitingReasonKind::ErrorMessage,
    },
];

fn resolve_fallback_waiting_reason(
    s: &TaskSnapshot,
    has_live_reviewer_child: bool,
    has_live_non_reviewer_child: bool,
) -> Option<String> {
    let is_waiting = s.status == TaskStatus::Waiting;
    let is_blocked = s.status == TaskStatus::Blocked;
    if !is_waiting && !is_blocked {
        return None;
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let kind = appsdk_table_engine::find_rule(TASK_FALLBACK_WAITING_REASON_TABLE, |r| {
        m(r.is_waiting, is_waiting)
            && m(r.is_blocked, is_blocked)
            && m(r.has_live_reviewer_child, has_live_reviewer_child)
            && m(r.has_live_non_reviewer_child, has_live_non_reviewer_child)
            && m(r.has_pending_approval, s.pending_approval.is_some())
            && m(r.has_error, s.error.is_some())
    })
    .expect("TASK_FALLBACK_WAITING_REASON_TABLE rules must be disjoint")
    .map(|r| r.kind)
    .unwrap_or(FallbackWaitingReasonKind::None);

    match kind {
        FallbackWaitingReasonKind::None => None,
        FallbackWaitingReasonKind::WaitingForReviewerChild => {
            Some("等待独立审查结果".to_string())
        }
        FallbackWaitingReasonKind::WaitingForSubtaskChild => {
            Some("等待子任务交付结果".to_string())
        }
        FallbackWaitingReasonKind::PendingApprovalReason => {
            s.pending_approval.as_ref().map(|a| a.reason.clone())
        }
        FallbackWaitingReasonKind::ErrorMessage => s.error.as_ref().map(|e| e.message.clone()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewGoalSourceKind {
    RequirementsFile,
    ActiveRootTask,
    ProjectWorkspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewGoalSourceRule {
    pub has_requirements_probe: Option<bool>,
    pub has_active_root_task: Option<bool>,
    pub source_kind: OverviewGoalSourceKind,
    pub source_code: &'static str,
}

// @table:decisions object=OverviewGoalSourceDecision module=s11_project_center
pub const OVERVIEW_GOAL_SOURCE_DECISION_TABLE: &[OverviewGoalSourceRule] = &[
    OverviewGoalSourceRule {
        has_requirements_probe: Some(true),
        has_active_root_task: None,
        source_kind: OverviewGoalSourceKind::RequirementsFile,
        source_code: "requirements_file",
    },
    OverviewGoalSourceRule {
        has_requirements_probe: Some(false),
        has_active_root_task: Some(true),
        source_kind: OverviewGoalSourceKind::ActiveRootTask,
        source_code: "active_root_task",
    },
    OverviewGoalSourceRule {
        has_requirements_probe: Some(false),
        has_active_root_task: Some(false),
        source_kind: OverviewGoalSourceKind::ProjectWorkspace,
        source_code: "project_workspace",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrgentInternalProgressRule {
    pub is_pending_review: Option<bool>,
    pub is_failed_or_dead_upstream: Option<bool>,
    pub has_live_owner_task: Option<bool>,
    pub has_open_parent: Option<bool>,
    pub parent_is_running: Option<bool>,
    pub parent_is_waiting: Option<bool>,
    pub state_code: &'static str,
    pub label: &'static str,
    pub use_parent_actor: bool,
    pub include_handler_task_id: bool,
}

// @table:decisions object=UrgentInternalProgressState module=s11_project_center
pub const URGENT_INTERNAL_PROGRESS_STATE_TABLE: &[UrgentInternalProgressRule] = &[
    UrgentInternalProgressRule {
        is_pending_review: Some(true),
        is_failed_or_dead_upstream: Some(false),
        has_live_owner_task: Some(true),
        has_open_parent: None,
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "in_progress",
        label: "验收处理中（运行中）",
        use_parent_actor: false,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(true),
        is_failed_or_dead_upstream: Some(false),
        has_live_owner_task: Some(false),
        has_open_parent: None,
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "awaiting_handler",
        label: "等待接收方验收",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(true),
        parent_is_waiting: None,
        state_code: "in_progress",
        label: "父任务正在检查处置",
        use_parent_actor: true,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(false),
        parent_is_waiting: Some(true),
        state_code: "waiting_parent",
        label: "等待父任务核查",
        use_parent_actor: true,
        include_handler_task_id: true,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(true),
        parent_is_running: Some(false),
        parent_is_waiting: Some(false),
        state_code: "orphan_pending",
        label: "无活跃父任务 · 等待交互 Agent 核查",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
    UrgentInternalProgressRule {
        is_pending_review: Some(false),
        is_failed_or_dead_upstream: Some(true),
        has_live_owner_task: None,
        has_open_parent: Some(false),
        parent_is_running: None,
        parent_is_waiting: None,
        state_code: "orphan_pending",
        label: "无活跃父任务 · 等待交互 Agent 核查",
        use_parent_actor: false,
        include_handler_task_id: false,
    },
];

fn index_project_task_topology(
    ctx: &ProjectCenterReadContext,
    req: ProjectOverviewRequest,
) -> Result<IndexedOverviewScope, String> {
    let _ = ctx.indexed_topology();
    Ok(IndexedOverviewScope {
        include_overview: req.include_overview,
        include_board: req.include_board,
        total_tasks: ctx.tasks.len(),
    })
}

fn collect_overview_needs_attention(
    ctx: &ProjectCenterReadContext,
) -> Result<(Vec<Value>, HashSet<String>), String> {
        let mut needs_attention: Vec<Value> = Vec::new();
        let mut needs_attention_task_ids: HashSet<String> = HashSet::new();
        for pt in &ctx.tasks {
            let s = &pt.snapshot;
            let is_eligible_wait_state =
                shared_task_lifecycle_flags(s.status).is_waiting_or_paused
                    && s.stage != Some(TaskStage::Closed);
            let is_mem = s
                .agent_key
                .as_deref()
                .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Memory)
                .unwrap_or(false)
                || s.dispatch_purpose
                    .as_ref()
                    .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background);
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
            })?;

            match kind {
                TaskNeedsAttentionKind::None => {}
                TaskNeedsAttentionKind::AskUser => {
                    needs_attention_task_ids.insert(s.task_id.clone());
                    let initiator = s
                        .pending_approval
                        .as_ref()
                        .map(|a| a.origin_initiator.clone())
                        .or_else(|| s.agent_key.clone())
                        .unwrap_or_else(|| ctx.default_explicit.clone());
                    let question = s
                        .pending_ask
                        .as_ref()
                        .map(|a| a.question.clone())
                        .or_else(|| s.pending_approval.as_ref().map(|a| a.reason.clone()))
                        .unwrap_or_default();
                    let attr = resolve_task_source_attribution(ctx, s, Some(&initiator));
                    let display_title = clean_display_title(&s.title);
                    let (root_tid, root_title, parent_tid, parent_title) =
                        resolve_task_hierarchy_titles(ctx, s);
                    let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                        UrgentItemKind::AskUser,
                        &attr.source_project_id,
                        &attr.source_project_name,
                        &initiator,
                        Some(&s.task_id),
                    )?;
                    needs_attention.push(json!({
                        "kind": "ask_user",
                        "id": s.task_id,
                        "title": s.title,
                        "displayTitle": display_title,
                        "question": question,
                        "sourceTaskId": s.task_id,
                        "rootTaskId": root_tid,
                        "rootTaskTitle": root_title,
                        "parentTaskId": parent_tid,
                        "parentTaskTitle": parent_title,
                        "initiator": initiator,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "handlerKind": handler_kind,
                        "actionGuidance": action_guidance,
                        "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "session",
                            "panel": Value::Null,
                            "projectId": attr.source_project_id,
                            "agentKey": initiator,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }));
                }
                TaskNeedsAttentionKind::Approval => {
                    if let Some(ap) = s.pending_approval.as_ref() {
                        needs_attention_task_ids.insert(s.task_id.clone());
                        let attr =
                            resolve_task_source_attribution(ctx, s, Some(&ap.origin_initiator));
                        let display_title = clean_display_title(&s.title);
                        let (root_tid, root_title, parent_tid, parent_title) =
                            resolve_task_hierarchy_titles(ctx, s);
                        let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                            UrgentItemKind::Approval,
                            &attr.source_project_id,
                            &attr.source_project_name,
                            &ap.origin_initiator,
                            Some(&s.task_id),
                        )?;
                        needs_attention.push(json!({
                            "kind": "approval",
                            "id": ap.approval_id,
                            "title": s.title,
                            "displayTitle": display_title,
                            "question": ap.reason,
                            "sourceTaskId": s.task_id,
                            "rootTaskId": root_tid,
                            "rootTaskTitle": root_title,
                            "parentTaskId": parent_tid,
                            "parentTaskTitle": parent_title,
                            "initiator": ap.origin_initiator,
                            "sourceMachine": attr.source_machine,
                            "sourceProjectId": attr.source_project_id,
                            "sourceProjectName": attr.source_project_name,
                            "sourceRole": attr.source_role,
                            "sourceActorLabel": attr.source_actor_label,
                            "handlerKind": handler_kind,
                            "actionGuidance": action_guidance,
                            "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                            "updatedAt": s.updated_at,
                            "targetRoute": {
                                "view": "approvals",
                                "panel": Value::Null,
                                "projectId": attr.source_project_id,
                                "agentKey": ap.origin_initiator,
                                "taskId": s.task_id,
                                "designId": Value::Null,
                            }
                        }));
                    }
                }
            }
        }

        for d in &ctx.design_sessions {
            if d.status == DesignSessionStatus::PausedForHuman {
                if let Some(ref tid) = d.active_task_id {
                    needs_attention_task_ids.insert(tid.clone());
                }
                let pid = if d.project_id.trim().is_empty() {
                    &ctx.project_id
                } else {
                    &d.project_id
                };
                let initiator = if is_global_project(pid) {
                    ctx.default_explicit.clone()
                } else {
                    ha_types::default_explicit_agent_for_project(pid)
                };
                let source_project_name = resolve_project_display_name(ctx, pid);
                let role_code = if is_global_project(pid) {
                    "ceo"
                } else {
                    "explicit"
                };
                let source_actor_label =
                    format_source_actor_label(pid, &source_project_name, role_code);
                let source_machine = if ctx.local_node_id.trim().is_empty() {
                    "本机".to_string()
                } else {
                    ctx.local_node_id.clone()
                };
                let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                    UrgentItemKind::DesignPausedForHuman,
                    pid,
                    &source_project_name,
                    &initiator,
                    d.active_task_id.as_deref(),
                )?;
                needs_attention.push(json!({
                    "kind": "design_paused_for_human",
                    "id": d.design_id,
                    "title": d.title,
                    "displayTitle": clean_display_title(&d.title),
                    "question": d
                        .status_message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Design 方案等待你介入或确认"),
                    "sourceTaskId": d.active_task_id,
                    "initiator": initiator,
                    "sourceMachine": source_machine,
                    "sourceProjectId": pid,
                    "sourceProjectName": source_project_name,
                    "sourceRole": role_code,
                    "sourceActorLabel": source_actor_label,
                    "handlerKind": handler_kind,
                    "actionGuidance": action_guidance,
                    "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                    "updatedAt": d.updated_at,
                    "targetRoute": {
                        "view": "design",
                        "panel": "design",
                        "projectId": pid,
                        "agentKey": initiator,
                        "taskId": d.active_task_id,
                        "designId": d.design_id,
                    }
                }));
            }
        }

        Ok((needs_attention, needs_attention_task_ids))
}

fn build_project_overview_json(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Result<Value, String> {
        let (needs_attention, needs_attention_task_ids) = collect_overview_needs_attention(ctx)?;
        let mut kpi_in_progress = 0usize;
        let mut kpi_pending_review = 0usize;
        let mut kpi_waiting = 0usize;
        let mut kpi_done = 0usize;
        for pt in &ctx.tasks {
            match topo.computed[&pt.snapshot.task_id].board_col {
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
        })?;

        let goal_rule = appsdk_table_engine::find_rule(OVERVIEW_GOAL_SOURCE_DECISION_TABLE, |r| {
            r.has_requirements_probe
                .is_none_or(|v| v == ctx.requirements_goal_probe.is_some())
                && r.has_active_root_task
                    .is_none_or(|v| v == !topo.active_root_indices.is_empty())
        })
        .expect("OVERVIEW_GOAL_SOURCE_DECISION_TABLE rules must be disjoint")
        .expect("OVERVIEW_GOAL_SOURCE_DECISION_TABLE must be exhaustive");
        let (goal_title, goal_source, requirements_path) = match goal_rule.source_kind {
            OverviewGoalSourceKind::RequirementsFile => {
                let (req_title, req_path) = ctx
                    .requirements_goal_probe
                    .as_ref()
                    .expect("checked requirements_goal_probe");
                (req_title.clone(), goal_rule.source_code, Some(req_path.clone()))
            }
            OverviewGoalSourceKind::ActiveRootTask => {
                let first_act_idx = topo.active_root_indices[0];
                (
                    ctx.tasks[first_act_idx].snapshot.title.clone(),
                    goal_rule.source_code,
                    None,
                )
            }
            OverviewGoalSourceKind::ProjectWorkspace => {
                (ctx.project_name.clone(), goal_rule.source_code, None)
            }
        };

        let mut executing_now: Vec<Value> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col
                    == ProjectCenterBoardColumn::InProgress
            })
            .map(|pt| {
                let s = &pt.snapshot;
                let owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&ctx.default_implicit);
                let attr = resolve_task_source_attribution(ctx, s, Some(owner));
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "displayTitle": clean_display_title(&s.title),
                    "owner": owner,
                    "ownerRole": role_label_for_task(s),
                    "sourceMachine": attr.source_machine,
                    "sourceProjectId": attr.source_project_id,
                    "sourceProjectName": attr.source_project_name,
                    "sourceRole": attr.source_role,
                    "sourceActorLabel": attr.source_actor_label,
                    "priorityTier": OverviewPriorityTier::Running.as_str(),
                    "currentStep": pt.current_progress(),
                    "subagentRole": s.subagent_role,
                    "runtimeStatus": pt.runtime_status,
                    "isRuntimeBusy": pt.runtime_status == AgentRuntimeStatus::Busy,
                    "waitingOnTimer": pt.waiting_on_timer,
                    "waitingOnManagedExec": pt.waiting_on_managed_exec,
                    "runningManagedExecCount": pt.running_managed_exec_count,
                    "lastActivityAt": pt.effective_last_activity_at(),
                    "updatedAt": s.updated_at,
                })
            })
            .collect();
        executing_now.sort_by(|a, b| {
            b["updatedAt"]
                .as_str()
                .unwrap_or("")
                .cmp(a["updatedAt"].as_str().unwrap_or(""))
        });

        let build_goal_card = |root_idx: usize, is_active: bool| -> Value {
            let root = &ctx.tasks[root_idx];
            let subtree_ids = collect_subtree_ids_from_map(
                &root.snapshot.task_id,
                &topo.index_by_id,
                &topo.children_by_parent,
            );
            let total_nodes = subtree_ids.len();
            let mut done_nodes = 0usize;
            let mut in_prog = 0usize;
            let mut pend_rev = 0usize;
            let mut wait_cnt = 0usize;
            let mut live_summary: Option<String> = None;
            let mut has_busy_node = false;
            let mut latest_activity_at = root.effective_last_activity_at().to_string();
            for nid in &subtree_ids {
                if let (Some(&nidx), Some(cf)) =
                    (topo.index_by_id.get(nid), topo.computed.get(nid))
                {
                    let node = &ctx.tasks[nidx];
                    if node.runtime_status == AgentRuntimeStatus::Busy {
                        has_busy_node = true;
                    }
                    let node_act = node.effective_last_activity_at();
                    if node_act > latest_activity_at.as_str() {
                        latest_activity_at = node_act.to_string();
                    }
                    match cf.board_col {
                        ProjectCenterBoardColumn::InProgress => {
                            in_prog += 1;
                            if live_summary.is_none() {
                                live_summary = Some(node.current_progress());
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
            let current_summary = live_summary.unwrap_or_else(|| root.current_progress());
            let leader = topo
                .leader_by_root
                .get(&root.snapshot.task_id)
                .map(|(l, _)| l.clone())
                .unwrap_or_else(|| ctx.default_explicit.clone());
            let attr = resolve_task_source_attribution(ctx, &root.snapshot, Some(&leader));
            let tier = if is_active {
                if pend_rev > 0 {
                    OverviewPriorityTier::Urgent
                } else {
                    OverviewPriorityTier::Running
                }
            } else {
                OverviewPriorityTier::Completed
            };
            json!({
                "rootTaskId": root.snapshot.task_id,
                "title": root.snapshot.title,
                "displayTitle": clean_display_title(&root.snapshot.title),
                "leader": leader,
                "sourceMachine": attr.source_machine,
                "sourceProjectId": attr.source_project_id,
                "sourceProjectName": attr.source_project_name,
                "sourceRole": attr.source_role,
                "sourceActorLabel": attr.source_actor_label,
                "priorityTier": tier.as_str(),
                "isActive": is_active,
                "status": root.snapshot.status,
                "doneNodes": done_nodes,
                "totalNodes": total_nodes,
                "currentSummary": current_summary,
                "inProgressCount": in_prog,
                "pendingReviewCount": pend_rev,
                "waitingCount": wait_cnt,
                "hasBusyNode": has_busy_node,
                "lastActivityAt": latest_activity_at,
                "completedAt": (!is_active).then(|| root.snapshot.closed_at.as_deref().unwrap_or(&root.snapshot.updated_at)),
                "availableOperations": root.available_operations,
            })
        };

        let work_goals: Vec<Value> = topo
            .active_root_indices
            .iter()
            .take(12)
            .map(|&ridx| build_goal_card(ridx, true))
            .collect();
        let historical_total = topo.historical_root_indices.len();
        let historical_goals: Vec<Value> = topo
            .historical_root_indices
            .iter()
            .skip(ctx.history_offset)
            .take(ctx.history_limit)
            .map(|&ridx| build_goal_card(ridx, false))
            .collect();
        let historical_has_more =
            ctx.history_offset.saturating_add(historical_goals.len()) < historical_total;

        let mut deliverable_candidates: Vec<&ProjectCenterTaskEntry> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                pt.snapshot.status == TaskStatus::Succeeded
                    || pt.snapshot.delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered)
            })
            .collect();
        deliverable_candidates.sort_by(|a, b| {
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
        let deliverables_total = deliverable_candidates.len();
        let recent_deliverables: Vec<Value> = deliverable_candidates
            .into_iter()
            .take(ctx.deliverables_limit)
            .map(|pt| {
                let s = &pt.snapshot;
                let cf = &topo.computed[&s.task_id];
                let (deliverable_content, full_content_available) = ctx
                    .deliverables_by_task_id
                    .get(&s.task_id)
                    .cloned()
                    .unwrap_or((None, false));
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
                let attr = resolve_task_source_attribution(ctx, s, None);
                let deliv_owner = s
                    .current_owner
                    .as_deref()
                    .or(s.agent_key.as_deref())
                    .unwrap_or(&ctx.default_implicit);
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "displayTitle": clean_display_title(&s.title),
                    "owner": deliv_owner,
                    "deliveryOutcome": s.delivery_outcome,
                    "reportPath": cf.report_path,
                    "summary": summary,
                    "deliverableContent": deliverable_content,
                    "completedAt": s.closed_at.as_deref().unwrap_or(&s.updated_at),
                    "fullContentAvailable": full_content_available,
                    "sourceMachine": attr.source_machine,
                    "sourceProjectId": attr.source_project_id,
                    "sourceProjectName": attr.source_project_name,
                    "sourceRole": attr.source_role,
                    "sourceActorLabel": attr.source_actor_label,
                    "priorityTier": OverviewPriorityTier::Completed.as_str(),
                })
            })
            .collect();

        // Build unified 3-tier overview (Urgent / RunningByProject / Completed) via table engine.
        let mut urgent_candidates: Vec<(u8, String, String, Value)> = Vec::new();
        for item in &needs_attention {
            let mut val = item.clone();
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "urgentKind".to_string(),
                    item.get("kind").cloned().unwrap_or(Value::Null),
                );
            }
            let ts = item["updatedAt"].as_str().unwrap_or("").to_string();
            let id = item["id"].as_str().unwrap_or("").to_string();
            urgent_candidates.push((0, ts, id, val));
        }

        #[derive(Default)]
        struct ProjectRunAccum {
            project_name: String,
            in_progress: usize,
            pending_review: usize,
            waiting: usize,
            has_busy_node: bool,
            latest_updated_at: String,
            latest_activity_at: String,
            tasks: Vec<(u8, String, String, Value)>,
        }
        let mut project_groups: BTreeMap<String, ProjectRunAccum> = BTreeMap::new();

        for pt in &ctx.tasks {
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let needs_att = needs_attention_task_ids.contains(&s.task_id);
            let has_live_children = topo
                .children_by_parent
                .get(&s.task_id)
                .is_some_and(|cids| {
                    cids.iter().any(|cid| {
                        topo.index_by_id.get(cid).is_some_and(|&cidx| {
                            let cs = &ctx.tasks[cidx].snapshot;
                            let flags = shared_task_lifecycle_flags(cs.status);
                            !cs.archived
                                && cs.stage != Some(TaskStage::Closed)
                                && flags.is_live
                                && cs.status != TaskStatus::ReadyForReview
                        })
                    })
                });
            let has_dead_ancestor = has_terminated_ancestor(s, &ctx.snaps_by_id);
            let is_pending_review = cf.board_col == ProjectCenterBoardColumn::PendingReview
                && !has_live_children
                && !has_dead_ancestor;
            let raw_failed_unclosed = shared_task_lifecycle_flags(s.status).is_failed_or_cancelled
                && s.stage != Some(TaskStage::Closed);
            let superseded_by_newer_sibling = raw_failed_unclosed
                && s.parent_task_id.as_deref().is_some_and(|pid| {
                    topo.children_by_parent.get(pid).is_some_and(|cids| {
                        cids.iter().any(|cid| {
                            cid != &s.task_id
                                && topo.index_by_id.get(cid).is_some_and(|&cidx| {
                                    let cs = &ctx.tasks[cidx].snapshot;
                                    !cs.archived
                                        && cs.subagent_role == s.subagent_role
                                        && cs.created_at > s.created_at
                                        && matches!(
                                            cs.status,
                                            TaskStatus::Running
                                                | TaskStatus::Queued
                                                | TaskStatus::Created
                                                | TaskStatus::Waiting
                                                | TaskStatus::ReadyForReview
                                                | TaskStatus::Succeeded
                                        )
                                })
                        })
                    })
                });
            let parent_entry = s
                .parent_task_id
                .as_deref()
                .and_then(|pid| topo.index_by_id.get(pid).map(|&pidx| &ctx.tasks[pidx]))
                .filter(|pe| !pe.snapshot.archived && pe.snapshot.stage != Some(TaskStage::Closed));
            let parent_is_running = parent_entry.is_some_and(|pe| {
                matches!(pe.snapshot.status, TaskStatus::Running | TaskStatus::Queued)
                    || pe.runtime_status == AgentRuntimeStatus::Busy
            });
            let parent_is_waiting = parent_entry.is_some_and(|pe| {
                matches!(
                    pe.snapshot.status,
                    TaskStatus::Waiting | TaskStatus::ReadyForReview
                )
            });
            let failed_visibility = evaluate_failed_task_overview_visibility(
                FailedTaskOverviewVisibilityFacts {
                    is_failed_or_stopped_unclosed: raw_failed_unclosed,
                    has_dead_ancestor,
                    superseded_by_newer_sibling,
                    parent_is_actively_handling: parent_is_running,
                },
            )?;
            let is_failed_unclosed = matches!(
                failed_visibility,
                FailedTaskOverviewVisibility::ShowWithLiveHandling
                    | FailedTaskOverviewVisibility::ShowNeedsInternalRecovery
            );
            let is_completed = cf.board_col == ProjectCenterBoardColumn::Done
                && !shared_task_lifecycle_flags(s.status).is_failed_or_cancelled;
            let tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
                needs_attention: needs_att,
                dead_upstream_blocked: cf.dead_producer,
                is_pending_review,
                is_failed_unclosed,
                is_completed,
            })?;

            let owner = s
                .current_owner
                .as_deref()
                .or(s.agent_key.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let initiator = s
                .creator_id
                .as_deref()
                .or(s.manager_id.as_deref())
                .unwrap_or(owner);
            let attr = resolve_task_source_attribution(ctx, s, Some(owner));
            let display_title = clean_display_title(&s.title);
            let target_agent = if is_global_project(&attr.source_project_id) {
                DEFAULT_CEO_AGENT_KEY.to_string()
            } else {
                ha_types::default_explicit_agent_for_project(&attr.source_project_id)
            };

            if tier == OverviewPriorityTier::Urgent && !needs_att {
                let (urgent_kind_enum, urgent_kind, sort_rank, question) = if cf.dead_producer {
                    (
                        UrgentItemKind::DeadUpstream,
                        "dead_upstream",
                        1u8,
                        cf.waiting_reason
                            .clone()
                            .unwrap_or_else(|| "前置依赖已终止或无生产者，需核查或清理".to_string()),
                    )
                } else if is_pending_review {
                    let rank = if s.parent_task_id.is_none() || s.ticket_id.is_some() {
                        2u8
                    } else {
                        3u8
                    };
                    let summary = s
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| pt.current_progress());
                    (UrgentItemKind::PendingReview, "pending_review", rank, summary)
                } else {
                    let summary = s
                        .error
                        .as_ref()
                        .map(|e| e.message.clone())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| pt.current_progress());
                    (UrgentItemKind::Failed, "failed", 4u8, summary)
                };
                let (handler_kind, action_guidance) = build_urgent_action_guidance_json(
                    urgent_kind_enum,
                    &attr.source_project_id,
                    &attr.source_project_name,
                    &target_agent,
                    Some(&s.task_id),
                )?;
                let live_owner_task = (urgent_kind_enum == UrgentItemKind::PendingReview)
                    .then(|| {
                        ctx.tasks.iter().find(|cand| {
                            let cs = &cand.snapshot;
                            !cs.archived
                                && cs.stage != Some(TaskStage::Closed)
                                && (cs.current_owner.as_deref() == Some(owner)
                                    || cs.agent_key.as_deref() == Some(owner))
                                && (matches!(cs.status, TaskStatus::Running | TaskStatus::Queued)
                                    || cand.runtime_status == AgentRuntimeStatus::Busy)
                        })
                    })
                    .flatten();
                let is_pr_kind = urgent_kind_enum == UrgentItemKind::PendingReview;
                let is_fail_or_dead = matches!(
                    urgent_kind_enum,
                    UrgentItemKind::Failed | UrgentItemKind::DeadUpstream
                );
                let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
                let internal_progress = appsdk_table_engine::find_rule(
                    URGENT_INTERNAL_PROGRESS_STATE_TABLE,
                    |r| {
                        m(r.is_pending_review, is_pr_kind)
                            && m(r.is_failed_or_dead_upstream, is_fail_or_dead)
                            && m(r.has_live_owner_task, live_owner_task.is_some())
                            && m(r.has_open_parent, parent_entry.is_some())
                            && m(r.parent_is_running, parent_is_running)
                            && m(r.parent_is_waiting, parent_is_waiting)
                    },
                )
                .expect("URGENT_INTERNAL_PROGRESS_STATE_TABLE rules must be disjoint")
                .map(|rule| {
                    let actor_label = if is_pr_kind {
                        format_actor_key_display(ctx, owner, &attr)
                    } else if rule.use_parent_actor {
                        parent_entry
                            .map(|pe| clean_display_title(&pe.snapshot.title))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| format_actor_key_display(ctx, &target_agent, &attr))
                    } else {
                        format_actor_key_display(ctx, &target_agent, &attr)
                    };
                    let last_act = if is_pr_kind {
                        live_owner_task
                            .map(|lt| lt.effective_last_activity_at())
                            .unwrap_or_else(|| pt.effective_last_activity_at())
                    } else if rule.use_parent_actor {
                        parent_entry
                            .map(|pe| pe.effective_last_activity_at())
                            .unwrap_or_else(|| pt.effective_last_activity_at())
                    } else {
                        pt.effective_last_activity_at()
                    };
                    let mut obj = json!({
                        "state": rule.state_code,
                        "label": rule.label,
                        "actorLabel": actor_label,
                        "lastActivityAt": last_act,
                    });
                    if rule.include_handler_task_id {
                        let handler_tid = if is_pr_kind {
                            live_owner_task.map(|lt| lt.snapshot.task_id.as_str())
                        } else {
                            parent_entry.map(|pe| pe.snapshot.task_id.as_str())
                        };
                        if let (Some(map), Some(htid)) = (obj.as_object_mut(), handler_tid) {
                            map.insert("handlerTaskId".into(), Value::String(htid.to_string()));
                        }
                    }
                    obj
                })
                .unwrap_or(Value::Null);
                let (root_tid, root_title, parent_tid, parent_title) =
                    resolve_task_hierarchy_titles(ctx, s);
                urgent_candidates.push((
                    sort_rank,
                    s.updated_at.clone(),
                    s.task_id.clone(),
                    json!({
                        "kind": urgent_kind,
                        "urgentKind": urgent_kind,
                        "id": s.task_id,
                        "sourceTaskId": s.task_id,
                        "rootTaskId": root_tid,
                        "rootTaskTitle": root_title,
                        "parentTaskId": parent_tid,
                        "parentTaskTitle": parent_title,
                        "title": s.title,
                        "displayTitle": display_title,
                        "question": question,
                        "initiator": initiator,
                        "owner": owner,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "handlerKind": handler_kind,
                        "actionGuidance": action_guidance,
                        "internalProgress": internal_progress,
                        "priorityTier": OverviewPriorityTier::Urgent.as_str(),
                        "boardLane": cf.board_col.as_str(),
                        "businessStatus": cf.business_status,
                        "deadProducer": cf.dead_producer,
                        "availableOperations": pt.available_operations,
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "board",
                            "panel": "board",
                            "projectId": attr.source_project_id,
                            "agentKey": target_agent,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }),
                ));
            }

            if matches!(
                cf.board_col,
                ProjectCenterBoardColumn::InProgress
                    | ProjectCenterBoardColumn::PendingReview
                    | ProjectCenterBoardColumn::Pending
            ) && !(cf.board_col == ProjectCenterBoardColumn::Pending && cf.dead_producer)
            {
                let entry = project_groups
                    .entry(attr.source_project_id.clone())
                    .or_insert_with(|| ProjectRunAccum {
                        project_name: attr.source_project_name.clone(),
                        ..Default::default()
                    });
                if s.updated_at > entry.latest_updated_at {
                    entry.latest_updated_at = s.updated_at.clone();
                }
                let eff_act = pt.effective_last_activity_at();
                if eff_act > entry.latest_activity_at.as_str() {
                    entry.latest_activity_at = eff_act.to_string();
                }
                let is_task_busy = pt.runtime_status == AgentRuntimeStatus::Busy;
                if is_task_busy {
                    entry.has_busy_node = true;
                }
                let lane_rank = match cf.board_col {
                    ProjectCenterBoardColumn::InProgress => {
                        entry.in_progress += 1;
                        0u8
                    }
                    ProjectCenterBoardColumn::PendingReview => {
                        entry.pending_review += 1;
                        1u8
                    }
                    ProjectCenterBoardColumn::Pending => {
                        entry.waiting += 1;
                        2u8
                    }
                    ProjectCenterBoardColumn::Done => 3u8,
                };
                entry.tasks.push((
                    lane_rank,
                    s.updated_at.clone(),
                    s.task_id.clone(),
                    json!({
                        "taskId": s.task_id,
                        "title": s.title,
                        "displayTitle": display_title,
                        "owner": owner,
                        "ownerRole": role_label_for_task(s),
                        "subagentRole": s.subagent_role,
                        "sourceMachine": attr.source_machine,
                        "sourceProjectId": attr.source_project_id,
                        "sourceProjectName": attr.source_project_name,
                        "sourceRole": attr.source_role,
                        "sourceActorLabel": attr.source_actor_label,
                        "boardLane": cf.board_col.as_str(),
                        "businessStatus": cf.business_status,
                        "currentProgress": pt.current_progress(),
                        "priorityTier": tier.as_str(),
                        "runtimeStatus": pt.runtime_status,
                        "isRuntimeBusy": is_task_busy,
                        "waitingOnTimer": pt.waiting_on_timer,
                        "waitingOnManagedExec": pt.waiting_on_managed_exec,
                        "runningManagedExecCount": pt.running_managed_exec_count,
                        "lastActivityAt": eff_act,
                        "updatedAt": s.updated_at,
                        "targetRoute": {
                            "view": "board",
                            "panel": "board",
                            "projectId": attr.source_project_id,
                            "agentKey": target_agent,
                            "taskId": s.task_id,
                            "designId": Value::Null,
                        }
                    }),
                ));
            }
        }

        urgent_candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        let urgent_total = urgent_candidates.len();
        let human_urgent_total = urgent_candidates
            .iter()
            .filter(|(_, _, _, v)| v["handlerKind"].as_str() == Some("human"))
            .count();
        let internal_urgent_total = urgent_total.saturating_sub(human_urgent_total);
        let urgent_items: Vec<Value> = urgent_candidates
            .into_iter()
            .take(40)
            .map(|(_, _, _, v)| v)
            .collect();

        let mut running_groups: Vec<(usize, usize, String, String, Value)> = project_groups
            .into_iter()
            .map(|(pid, mut acc)| {
                acc.tasks.sort_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
                let total_active = acc.in_progress + acc.pending_review + acc.waiting;
                let active_tasks: Vec<Value> =
                    acc.tasks.into_iter().take(6).map(|(_, _, _, v)| v).collect();
                let val = json!({
                    "projectId": pid,
                    "projectName": acc.project_name,
                    "inProgressCount": acc.in_progress,
                    "pendingReviewCount": acc.pending_review,
                    "waitingCount": acc.waiting,
                    "activeTaskCount": total_active,
                    "hasBusyNode": acc.has_busy_node,
                    "lastActivityAt": acc.latest_activity_at,
                    "latestUpdatedAt": acc.latest_updated_at,
                    "activeTasks": active_tasks,
                });
                (acc.in_progress, total_active, acc.latest_updated_at, pid, val)
            })
            .collect();
        running_groups.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        let running_by_project: Vec<Value> = running_groups
            .into_iter()
            .map(|(_, _, _, _, v)| v)
            .collect();

        let is_global_ceo_scope = is_global_project(&ctx.project_id) && !ctx.boot_check;
        let machine_name = if ctx.local_node_id.trim().is_empty() {
            "本机".to_string()
        } else {
            ctx.local_node_id.clone()
        };
        let online_nodes_count = ctx
            .cluster_nodes
            .iter()
            .filter(|n| n.get("online").and_then(Value::as_bool).unwrap_or(false))
            .count()
            .max(1);

        Ok(json!({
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
            "recentDeliverables": recent_deliverables.clone(),
            "recentDeliverablesTotal": deliverables_total,
            "tieredOverview": {
                "isGlobalCeoScope": is_global_ceo_scope,
                "machineName": machine_name,
                "counts": {
                    "urgent": urgent_total,
                    "humanUrgent": human_urgent_total,
                    "internalUrgent": internal_urgent_total,
                    "running": kpi_in_progress + kpi_waiting,
                    "inProgress": kpi_in_progress,
                    "waiting": kpi_waiting,
                    "pendingReview": kpi_pending_review,
                    "completed": deliverables_total,
                    "projects": ctx.total_managed_projects.max(1),
                    "activeProjects": running_by_project.len(),
                    "onlineNodes": online_nodes_count,
                    "totalNodes": ctx.cluster_nodes.len().max(1),
                },
                "urgent": urgent_items,
                "urgentTotal": urgent_total,
                "runningByProject": running_by_project,
                "completed": recent_deliverables,
                "clusterNodes": ctx.cluster_nodes,
            },
        }))
}

fn build_project_board_json(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Value {
        let fallback_leader = topo
            .active_root_indices
            .first()
            .and_then(|&ridx| {
                topo.leader_by_root
                    .get(&ctx.tasks[ridx].snapshot.task_id)
                    .map(|(l, _)| l.clone())
            })
            .unwrap_or_else(|| ctx.default_explicit.clone());

        let (board_scope, board_goal_title, board_leader) =
            if let Some(ref rid) = ctx.root_filter {
                if let Some(&ridx) = topo.index_by_id.get(rid) {
                    let rsnap = &ctx.tasks[ridx].snapshot;
                    let leader = topo
                        .leader_by_root
                        .get(rid)
                        .map(|(l, _)| l.clone())
                        .unwrap_or_else(|| resolve_leader_in_context(
                            rsnap,
                            &ctx.default_explicit,
                            &topo.children_by_parent,
                            &topo.index_by_id,
                            &ctx.tasks,
                        ));
                    ("task", Some(rsnap.title.clone()), leader)
                } else {
                    ("task", None, fallback_leader)
                }
            } else {
                ("project", None, fallback_leader)
            };

        let build_board_item = |pt: &ProjectCenterTaskEntry,
                                terminal_outcome: Option<&'static str>,
                                terminal_status_label: Option<&'static str>|
         -> Value {
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let owner = s
                .current_owner
                .as_deref()
                .or(s.agent_key.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let issuer = s
                .creator_id
                .as_deref()
                .or(s.manager_id.as_deref())
                .unwrap_or("user");
            let dependents = topo
                .dependents_by_dep
                .get(&s.task_id)
                .cloned()
                .unwrap_or_default();
            let (deliverable_content, full_content_available) = ctx
                .deliverables_by_task_id
                .get(&s.task_id)
                .cloned()
                .unwrap_or((None, false));
            let deliverable_summary = s
                .checkpoint
                .as_ref()
                .map(|c| c.summary.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| deliverable_content.clone());
            let attr = resolve_task_source_attribution(ctx, s, Some(owner));
            let display_title = clean_display_title(&s.title);
            let is_pending_review = cf.board_col == ProjectCenterBoardColumn::PendingReview;
            let is_failed_unclosed = shared_task_lifecycle_flags(s.status).is_failed_or_cancelled
                && s.stage != Some(TaskStage::Closed);
            let is_completed = cf.board_col == ProjectCenterBoardColumn::Done
                && !shared_task_lifecycle_flags(s.status).is_failed_or_cancelled;
            let priority_tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
                needs_attention: false,
                dead_upstream_blocked: cf.dead_producer,
                is_pending_review,
                is_failed_unclosed,
                is_completed,
            })
            .map(|t| t.as_str())
            .unwrap_or("running");
            let mut item = json!({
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
                "currentProgress": pt.current_progress(),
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
                    "providerId": pt.provider_id,
                    "model": pt.model,
                    "totalTokens": pt.total_tokens,
                    "workspaceCwd": s.workspace_cwd,
                    "reviewReceiptsCount": s.review_receipts.len(),
                },
                "availableOperations": pt.available_operations,
                "updatedAt": s.updated_at,
            });
            if let Some(obj) = item.as_object_mut() {
                obj.insert("displayTitle".into(), Value::String(display_title));
                obj.insert("sourceMachine".into(), Value::String(attr.source_machine));
                obj.insert("sourceProjectId".into(), Value::String(attr.source_project_id));
                obj.insert("sourceProjectName".into(), Value::String(attr.source_project_name));
                obj.insert("sourceRole".into(), Value::String(attr.source_role.to_string()));
                obj.insert("sourceActorLabel".into(), Value::String(attr.source_actor_label));
                obj.insert("priorityTier".into(), Value::String(priority_tier.to_string()));
            }
            item
        };

        let mut col_pending: Vec<Value> = Vec::new();
        let mut col_in_progress: Vec<Value> = Vec::new();
        let mut col_pending_review: Vec<Value> = Vec::new();
        let mut done_candidates: Vec<(
            &ProjectCenterTaskEntry,
            Option<&'static str>,
            Option<&'static str>,
        )> = Vec::new();
        let mut mine_count = 0usize;
        let mut succeeded_count = 0usize;
        let mut failed_count = 0usize;
        let mut stopped_count = 0usize;

        for &idx in &topo.scoped_indices {
            let pt = &ctx.tasks[idx];
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let owner = s
                .current_owner
                .as_deref()
                .or(s.agent_key.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let issuer = s
                .creator_id
                .as_deref()
                .or(s.manager_id.as_deref())
                .unwrap_or("user");
            if owner == ctx.viewer_agent_key || issuer == ctx.viewer_agent_key {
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
        let col_done: Vec<Value> = done_candidates
            .into_iter()
            .skip(ctx.done_offset)
            .take(ctx.done_limit)
            .map(|(pt, to, tsl)| build_board_item(pt, to, tsl))
            .collect();
        let done_has_more = ctx.done_offset.saturating_add(col_done.len()) < done_total;

        json!({
            "scope": board_scope,
            "rootTaskId": ctx.root_filter,
            "goalTitle": board_goal_title,
            "leader": board_leader,
            "doneTotal": done_total,
            "doneHasMore": done_has_more,
            "counts": {
                "all": topo.scoped_indices.len(),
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
        })
}

fn adjudicate_overview_and_deliverables(
    ctx: &ProjectCenterReadContext,
    scope: IndexedOverviewScope,
) -> Result<AdmittedProjectOverview, String> {
    let topo = ctx.indexed_topology();
    let overview = if scope.include_overview {
        Some(build_project_overview_json(ctx, topo)?)
    } else {
        None
    };
    let board = scope
        .include_board
        .then(|| build_project_board_json(ctx, topo));
    Ok(AdmittedProjectOverview {
        overview,
        board,
        leaders: topo.leaders_json.clone(),
    })
}

/// Compile-time wired S11 Project Center Overview & Board read-model chip (`S11ProjectOverview`).
#[compile_chips(typed)]
pub fn s11_project_overview(
) -> impl CompositeChip<ProjectCenterReadContext, ProjectOverviewRequest, AdmittedProjectOverview> {
    StaticChain::bind_chips(
        "S11ProjectOverview",
        "project_overview_request",
        "admitted_project_overview",
        [
            Chip::new(
                "IndexProjectTaskTopology",
                "project_overview_request",
                "indexed_overview_scope",
                Effect::Pure,
                index_project_task_topology,
            ),
            Chip::new(
                "AdjudicateOverviewAndDeliverables",
                "indexed_overview_scope",
                "admitted_project_overview",
                Effect::Pure,
                adjudicate_overview_and_deliverables,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Circuit 2 (`S11MemberDualStatus`):
//    AggregateManagementMemberLoad -> RankExecutionMemberDualStatus
// ---------------------------------------------------------------------------

/// Compact hot input port (`8` bytes `<= 64` bytes) for `S11MemberDualStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectMemberStatusRequest {
    pub exec_member_limit: usize,
}

impl Default for ProjectMemberStatusRequest {
    fn default() -> Self {
        Self {
            exec_member_limit: 24,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ManagementMemberProjection {
    pub management: Vec<Value>,
    pub exec_member_limit: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectMembers {
    pub members: Value,
}

fn aggregate_management_member_load(
    ctx: &ProjectCenterReadContext,
    req: ProjectMemberStatusRequest,
) -> Result<ManagementMemberProjection, String> {
    let topo = ctx.indexed_topology();
    let mut mgmt_keys: Vec<(String, &'static str, &'static str, bool)> = Vec::new();
    if is_global_project(&ctx.project_id) {
        let live = ctx
            .agent_live_map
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
        let exp_live = ctx
            .agent_live_map
            .get(&ctx.default_explicit)
            .copied()
            .unwrap_or(true);
        let imp_live = ctx
            .agent_live_map
            .get(&ctx.default_implicit)
            .copied()
            .unwrap_or(true);
        mgmt_keys.push((
            ctx.default_explicit.clone(),
            "explicit",
            "项目经理 (Explicit)",
            exp_live,
        ));
        mgmt_keys.push((
            ctx.default_implicit.clone(),
            "implicit",
            "执行负责人 (Implicit)",
            imp_live,
        ));
    }

    let mut management = Vec::with_capacity(mgmt_keys.len());
    for (akey, role_str, display_title, is_live) in mgmt_keys {
        let own_tasks: Vec<&ProjectCenterTaskEntry> = ctx
            .tasks
            .iter()
            .filter(|pt| {
                pt.snapshot.subagent_role.is_none()
                    && (pt.snapshot.agent_key.as_deref() == Some(akey.as_str())
                        || pt.snapshot.current_owner.as_deref() == Some(akey.as_str()))
            })
            .collect();
        let active_owned_count = own_tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col != ProjectCenterBoardColumn::Done
            })
            .count();
        let delegated_count = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col != ProjectCenterBoardColumn::Done
                    && (pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.manager_id.as_deref() == Some(akey.as_str()))
                    && (pt.snapshot.subagent_role.is_some()
                        || pt.snapshot.agent_key.as_deref() != Some(akey.as_str()))
            })
            .count();
        let pending_acceptance_count = ctx
            .tasks
            .iter()
            .filter(|pt| {
                topo.computed[&pt.snapshot.task_id].board_col
                    == ProjectCenterBoardColumn::PendingReview
                    && (pt.snapshot.manager_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.creator_id.as_deref() == Some(akey.as_str())
                        || pt.snapshot.current_owner.as_deref() == Some(akey.as_str()))
            })
            .count();

        let rep = own_tasks
            .iter()
            .find(|pt| ctx.active_set.contains(&pt.snapshot.task_id))
            .or_else(|| {
                own_tasks.iter().find(|pt| {
                    topo.computed[&pt.snapshot.task_id].board_col
                        == ProjectCenterBoardColumn::PendingReview
                })
            })
            .or_else(|| {
                own_tasks.iter().find(|pt| {
                    topo.computed[&pt.snapshot.task_id].board_col
                        == ProjectCenterBoardColumn::Pending
                })
            })
            .or_else(|| own_tasks.first())
            .copied();

        let in_active_pool = own_tasks
            .iter()
            .any(|pt| ctx.active_set.contains(&pt.snapshot.task_id));
        let has_ever_run = own_tasks.iter().any(|pt| task_has_ever_run(&pt.snapshot));
        let business_status = match rep {
            Some(pt) => topo.computed[&pt.snapshot.task_id].business_status,
            None => evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: false,
                is_closed: false,
                status: TaskStatus::Created,
                has_unsatisfied_dependency: false,
                awaits_review: false,
                has_error: false,
            })?,
        };
        let runtime_status = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
            agent_offline: !is_live,
            in_active_pool,
            has_ever_run,
        })?;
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

        management.push(json!({
            "agentKey": akey,
            "role": role_str,
            "displayTitle": display_title,
            "activeOwnedCount": active_owned_count,
            "delegatedCount": delegated_count,
            "pendingAcceptanceCount": pending_acceptance_count,
            "businessStatus": business_status,
            "runtimeStatus": runtime_status,
            "lastActivityAt": last_activity_at,
        }));
    }

    Ok(ManagementMemberProjection {
        management,
        exec_member_limit: req.exec_member_limit.clamp(1, 200),
    })
}

fn rank_execution_member_dual_status(
    ctx: &ProjectCenterReadContext,
    mgmt: ManagementMemberProjection,
) -> Result<AdmittedProjectMembers, String> {
    let topo = ctx.indexed_topology();
    let mut exec_tasks: Vec<&ProjectCenterTaskEntry> = ctx
        .tasks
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
        let a_col = topo.computed[&a.snapshot.task_id].board_col;
        let b_col = topo.computed[&b.snapshot.task_id].board_col;
        let rank = |col: ProjectCenterBoardColumn, tid: &str| -> u8 {
            if ctx.active_set.contains(tid) {
                return 5;
            }
            match col {
                ProjectCenterBoardColumn::InProgress => 4,
                ProjectCenterBoardColumn::PendingReview => 3,
                ProjectCenterBoardColumn::Pending => 2,
                ProjectCenterBoardColumn::Done => 1,
            }
        };
        rank(b_col, &b.snapshot.task_id)
            .cmp(&rank(a_col, &a.snapshot.task_id))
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
                .unwrap_or(&ctx.default_implicit);
            let role = role_label_for_task(s);
            seen_exec_members.insert((agent_key.to_string(), role))
        })
        .take(mgmt.exec_member_limit)
        .map(|pt| {
            let s = &pt.snapshot;
            let cf = &topo.computed[&s.task_id];
            let agent_key = s
                .agent_key
                .as_deref()
                .or(s.current_owner.as_deref())
                .unwrap_or(&ctx.default_implicit);
            let role = role_label_for_task(s);
            let is_active_task = cf.board_col != ProjectCenterBoardColumn::Done;
            let progress = pt.current_progress();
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

    Ok(AdmittedProjectMembers {
        members: json!({
            "management": mgmt.management,
            "execution": execution,
        }),
    })
}

/// Compile-time wired S11 Project Center dual Business/Runtime member status chip (`S11MemberDualStatus`).
#[compile_chips(typed)]
pub fn s11_member_dual_status(
) -> impl CompositeChip<ProjectCenterReadContext, ProjectMemberStatusRequest, AdmittedProjectMembers>
{
    StaticChain::bind_chips(
        "S11MemberDualStatus",
        "project_member_status_request",
        "admitted_project_members",
        [
            Chip::new(
                "AggregateManagementMemberLoad",
                "project_member_status_request",
                "management_member_projection",
                Effect::Pure,
                aggregate_management_member_load,
            ),
            Chip::new(
                "RankExecutionMemberDualStatus",
                "management_member_projection",
                "admitted_project_members",
                Effect::Pure,
                rank_execution_member_dual_status,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 5. Circuit 3 (`S11ExecutionGraph`):
//    SynthesizeDecompositionAndDepEdges -> ComputeCriticalPathAndAuditOverlay
// ---------------------------------------------------------------------------

/// Compact hot input port (`2` bytes `<= 64` bytes) for `S11ExecutionGraph`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectExecutionGraphRequest {
    pub include_full_graph: bool,
    pub boot_check: bool,
}

#[derive(Debug, Clone)]
pub struct RawExecutionGraphEdge {
    pub from: String,
    pub to: String,
    pub is_dependency: bool,
    pub satisfied: bool,
    pub waiting_reason: Option<String>,
    pub dead_target: bool,
}

#[derive(Debug, Clone)]
pub enum SynthesizedExecutionTopology {
    BootCheck(Option<Value>),
    Skipped,
    FullGraph {
        raw_edges: Vec<RawExecutionGraphEdge>,
        downstream_count_by_id: HashMap<String, usize>,
        incoming_dep_dead_by_id: HashMap<String, bool>,
        semantic_title_by_id: HashMap<String, String>,
        record_badges_by_id: HashMap<String, Vec<String>>,
        semantic_summary_by_id: HashMap<String, String>,
        semantic_role_by_id: HashMap<String, &'static str>,
        tree_root_by_id: HashMap<String, String>,
        tree_depth_by_id: HashMap<String, usize>,
        tree_indices_by_root: HashMap<String, Vec<usize>>,
        ordered_tree_ids: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectExecutionGraph {
    pub boot_graph: Option<Value>,
    pub graph: Option<Value>,
}

fn synthesize_decomposition_and_dep_edges(
    ctx: &ProjectCenterReadContext,
    req: ProjectExecutionGraphRequest,
) -> Result<SynthesizedExecutionTopology, String> {
    let topo = ctx.indexed_topology();

    if req.boot_check {
        if topo.active_root_indices.is_empty() {
            return Ok(SynthesizedExecutionTopology::BootCheck(None));
        }
        let graphs: Vec<Value> = topo
            .active_root_indices
            .iter()
            .map(|&ridx| {
                let root = &ctx.tasks[ridx];
                let nodes: Vec<Value> = collect_subtree_ids_from_map(
                    &root.snapshot.task_id,
                    &topo.index_by_id,
                    &topo.children_by_parent,
                )
                .into_iter()
                .filter(|id| {
                    topo.index_by_id
                        .get(id)
                        .is_some_and(|&nidx| is_unfinished_task(&ctx.tasks[nidx].snapshot))
                })
                .map(|id| {
                    let nidx = topo.index_by_id[&id];
                    let pt = &ctx.tasks[nidx];
                    let s = &pt.snapshot;
                    let cf = &topo.computed[&id];
                    let mut waits: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                    for dep in &s.depends_on {
                        if let Some((satisfied, reason)) =
                            topo.dep_edges_meta.get(&(dep.clone(), id.clone()))
                        {
                            if !*satisfied {
                                waits
                                    .entry(reason.as_deref().unwrap_or_default())
                                    .or_default()
                                    .push(dep.as_str());
                            }
                        }
                    }
                    let dependencies: Vec<Value> = waits
                        .into_iter()
                        .map(|(reason, ids)| {
                            json!({
                                "reason": reason,
                                "count": ids.len(),
                                "examples": ids.iter().take(4).collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    let approval = s.pending_approval.as_ref().map(|a| {
                        json!({
                            "approver": a.current_approver,
                            "requiresHuman": a.requires_human,
                            "live": pt.approver_live,
                            "paused": pt.approver_paused,
                        })
                    });
                    let parent_status = s
                        .parent_task_id
                        .as_deref()
                        .and_then(|p| topo.index_by_id.get(p))
                        .map(|&pidx| ctx.tasks[pidx].snapshot.status);
                    json!({
                        "taskId": id,
                        "title": s.title.chars().take(72).collect::<String>(),
                        "parentTaskId": s.parent_task_id,
                        "parentStatus": parent_status,
                        "owner": s.current_owner,
                        "role": role_label_for_task(s),
                        "status": s.status,
                        "stage": s.stage,
                        "active": pt.runtime_status == AgentRuntimeStatus::Busy,
                        "paused": pt.inference_paused,
                        "businessStatus": cf.business_status,
                        "runtimeStatus": cf.runtime_status,
                        "dependencyCount": s.depends_on.len(),
                        "unmetDependencies": dependencies,
                        "waitingOnTimer": pt.waiting_on_timer,
                        "waitingOnManagedExec": pt.waiting_on_managed_exec,
                        "runningManagedExecCount": pt.running_managed_exec_count,
                        "pendingAsk": s.pending_ask.is_some(),
                        "approval": approval,
                        "deadProducer": cf.dead_producer,
                        "recoveryOwner": cf.recovery_owner,
                        "resumeCheckpointId": s.resume_checkpoint_id,
                    })
                })
                .collect();
                let leader = topo
                    .leader_by_root
                    .get(&root.snapshot.task_id)
                    .map(|(l, _)| l.clone())
                    .unwrap_or_else(|| ctx.default_explicit.clone());
                json!({
                    "rootTaskId": root.snapshot.task_id,
                    "rootStatus": root.snapshot.status,
                    "leader": leader,
                    "nodes": nodes,
                })
            })
            .collect();
        return Ok(SynthesizedExecutionTopology::BootCheck(Some(json!({
            "projectId": ctx.project_id,
            "projectName": ctx.project_name,
            "graphs": graphs,
        }))));
    }

    if !req.include_full_graph {
        return Ok(SynthesizedExecutionTopology::Skipped);
    }

    let resolve_tree_root_and_depth = |task_id: &str| -> (String, usize) {
        let mut cur = task_id;
        let mut depth = 0usize;
        let mut seen: HashSet<&str> = HashSet::new();
        while seen.insert(cur) {
            let Some(&idx) = topo.index_by_id.get(cur) else {
                break;
            };
            if let Some(parent_id) = ctx.tasks[idx]
                .snapshot
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|p| {
                    !p.is_empty() && topo.index_by_id.contains_key(*p) && !seen.contains(*p)
                })
            {
                cur = parent_id;
                depth += 1;
            } else {
                break;
            }
        }
        (cur.to_string(), depth)
    };

    let mut raw_edges: Vec<RawExecutionGraphEdge> = Vec::new();
    let mut downstream_count_by_id: HashMap<String, usize> = HashMap::new();
    let mut incoming_dep_dead_by_id: HashMap<String, bool> = HashMap::new();

    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let target_dead = topo.computed[&s.task_id].dead_producer;
        if let Some(parent_id) = s
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && topo.scoped_ids.contains(*p))
        {
            raw_edges.push(RawExecutionGraphEdge {
                from: parent_id.to_string(),
                to: s.task_id.clone(),
                is_dependency: false,
                satisfied: s.status == TaskStatus::Succeeded,
                waiting_reason: None,
                dead_target: false,
            });
        }
        for dep_id in &s.depends_on {
            let (sat, reason) = topo
                .dep_edges_meta
                .get(&(dep_id.clone(), s.task_id.clone()))
                .cloned()
                .unwrap_or((false, None));
            *downstream_count_by_id.entry(dep_id.clone()).or_insert(0) += 1;
            let dep_req = s
                .dependency_requirements
                .get(dep_id)
                .copied()
                .unwrap_or_default();
            let dep_is_dead = !sat
                && target_dead
                && evaluate_dependency_wait_edge_in_scope(
                    ctx.snaps_by_id.get(dep_id),
                    dep_req,
                    &ctx.snaps_by_id,
                )
                .map(|p| p.requires_explicit_failure_recovery)
                .unwrap_or(true);
            if dep_is_dead {
                incoming_dep_dead_by_id.insert(s.task_id.clone(), true);
            }
            raw_edges.push(RawExecutionGraphEdge {
                from: dep_id.clone(),
                to: s.task_id.clone(),
                is_dependency: true,
                satisfied: sat,
                waiting_reason: reason,
                dead_target: dep_is_dead,
            });
        }
    }

    let mut semantic_title_by_id: HashMap<String, String> = HashMap::new();
    let mut record_badges_by_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut semantic_summary_by_id: HashMap<String, String> = HashMap::new();
    let mut semantic_role_by_id: HashMap<String, &'static str> = HashMap::new();
    let mut tree_root_by_id: HashMap<String, String> = HashMap::new();
    let mut tree_depth_by_id: HashMap<String, usize> = HashMap::new();
    let mut tree_indices_by_root: HashMap<String, Vec<usize>> = HashMap::new();

    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let cf = &topo.computed[&s.task_id];
        let (tree_root, depth) = resolve_tree_root_and_depth(&s.task_id);
        let ckpt_summary = s.checkpoint.as_ref().map(|c| c.summary.as_str());
        let sem_ctx = crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionContext {
            raw_title: &s.title,
            bug_ids: &s.bug_ids,
            waiting_reason: cf.waiting_reason.as_deref(),
            checkpoint_summary: ckpt_summary,
            directive: &s.directive,
            policy: &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
        };
        let crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionOutput {
            semantic_title: sem_title,
            record_badges: badges,
            semantic_summary: sem_summary,
        } = crate::subjects::s11_graph_semantic_plan::s11_graph_semantic_abstraction_plan()
            .run(&sem_ctx, crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionRequest {
                delivery_outcome: s.delivery_outcome,
            })
            .expect("S11GraphSemanticAbstractionPlan is infallible");
        let sem_role = resolve_graph_semantic_role(role_label_for_task(s)).unwrap_or("任务执行");

        semantic_title_by_id.insert(s.task_id.clone(), sem_title);
        record_badges_by_id.insert(s.task_id.clone(), badges);
        semantic_summary_by_id.insert(s.task_id.clone(), sem_summary);
        semantic_role_by_id.insert(s.task_id.clone(), sem_role);
        tree_root_by_id.insert(s.task_id.clone(), tree_root.clone());
        tree_depth_by_id.insert(s.task_id.clone(), depth);
        tree_indices_by_root.entry(tree_root).or_default().push(idx);
    }

    let mut ordered_tree_ids: Vec<String> = Vec::new();
    let mut seen_trees: HashSet<String> = HashSet::new();
    for &ridx in &topo.root_indices {
        let rid = &ctx.tasks[ridx].snapshot.task_id;
        if tree_indices_by_root.contains_key(rid) && seen_trees.insert(rid.clone()) {
            ordered_tree_ids.push(rid.clone());
        }
    }
    let mut extra_tree_keys: Vec<String> = tree_indices_by_root
        .keys()
        .filter(|k| !seen_trees.contains(*k))
        .cloned()
        .collect();
    extra_tree_keys.sort();
    for tid in extra_tree_keys {
        if seen_trees.insert(tid.clone()) {
            ordered_tree_ids.push(tid);
        }
    }

    Ok(SynthesizedExecutionTopology::FullGraph {
        raw_edges,
        downstream_count_by_id,
        incoming_dep_dead_by_id,
        semantic_title_by_id,
        record_badges_by_id,
        semantic_summary_by_id,
        semantic_role_by_id,
        tree_root_by_id,
        tree_depth_by_id,
        tree_indices_by_root,
        ordered_tree_ids,
    })
}

fn compute_critical_path_and_audit_overlay(
    ctx: &ProjectCenterReadContext,
    synth: SynthesizedExecutionTopology,
) -> Result<AdmittedProjectExecutionGraph, String> {
    let (
        raw_edges,
        downstream_count_by_id,
        incoming_dep_dead_by_id,
        semantic_title_by_id,
        record_badges_by_id,
        semantic_summary_by_id,
        semantic_role_by_id,
        tree_root_by_id,
        tree_depth_by_id,
        tree_indices_by_root,
        ordered_tree_ids,
    ) = match synth {
        SynthesizedExecutionTopology::BootCheck(boot) => {
            return Ok(AdmittedProjectExecutionGraph {
                boot_graph: boot,
                graph: None,
            });
        }
        SynthesizedExecutionTopology::Skipped => {
            return Ok(AdmittedProjectExecutionGraph {
                boot_graph: None,
                graph: None,
            });
        }
        SynthesizedExecutionTopology::FullGraph {
            raw_edges,
            downstream_count_by_id,
            incoming_dep_dead_by_id,
            semantic_title_by_id,
            record_badges_by_id,
            semantic_summary_by_id,
            semantic_role_by_id,
            tree_root_by_id,
            tree_depth_by_id,
            tree_indices_by_root,
            ordered_tree_ids,
        } => (
            raw_edges,
            downstream_count_by_id,
            incoming_dep_dead_by_id,
            semantic_title_by_id,
            record_badges_by_id,
            semantic_summary_by_id,
            semantic_role_by_id,
            tree_root_by_id,
            tree_depth_by_id,
            tree_indices_by_root,
            ordered_tree_ids,
        ),
    };

    let topo = ctx.indexed_topology();
    let mut critical_nodes_set: HashSet<String> = HashSet::new();
    let mut critical_edges_set: HashSet<String> = HashSet::new();
    let mut bottleneck_nodes_set: HashSet<String> = HashSet::new();
    let mut tree_summaries: Vec<Value> = Vec::with_capacity(ordered_tree_ids.len());

    let mut total_done_nodes = 0usize;
    let mut total_waiting_nodes = 0usize;
    let mut total_dead_nodes = 0usize;
    let mut total_review_nodes = 0usize;
    let mut total_active_nodes = 0usize;
    let mut all_trees_succeeded = !ordered_tree_ids.is_empty();
    let mut active_trees_count = 0usize;
    let mut primary_bottleneck: Option<(u32, String, String, String)> = None;

    for tree_id in &ordered_tree_ids {
        let tree_idxs = &tree_indices_by_root[tree_id];
        let tree_member_set: HashSet<&str> = tree_idxs
            .iter()
            .map(|&i| ctx.tasks[i].snapshot.task_id.as_str())
            .collect();

        let mut crit_nodes: Vec<GraphCriticalNodeInput> = Vec::with_capacity(tree_idxs.len());
        let mut done_nodes = 0usize;
        let mut waiting_nodes = 0usize;
        let mut dead_nodes = 0usize;
        let mut review_nodes = 0usize;
        let mut active_nodes = 0usize;
        let mut tree_all_succeeded = true;

        for &idx in tree_idxs {
            let s = &ctx.tasks[idx].snapshot;
            let cf = &topo.computed[&s.task_id];
            let weight =
                evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status)
                    .unwrap_or(10);
            let finished = s.stage == Some(TaskStage::Closed)
                || shared_task_lifecycle_flags(s.status).is_terminal;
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
            if is_unfinished_task(s) {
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
            let bn_weight = topo
                .computed
                .get(bn_id)
                .and_then(|cf| {
                    evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status).ok()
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
                    Some((bn_weight, bn_id.clone(), bn_title, tree_id.clone()));
            }
        }

        let global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
            has_dead_nodes: dead_nodes > 0,
            has_waiting_nodes: waiting_nodes > 0,
            has_review_nodes: review_nodes > 0,
            has_active_nodes: active_nodes > 0,
            all_succeeded: tree_all_succeeded,
        })?;

        total_done_nodes += done_nodes;
        total_waiting_nodes += waiting_nodes;
        total_dead_nodes += dead_nodes;
        total_review_nodes += review_nodes;
        total_active_nodes += active_nodes;
        if !tree_all_succeeded {
            all_trees_succeeded = false;
        }

        let (tree_leader, tree_is_active) = topo
            .leader_by_root
            .get(tree_id)
            .cloned()
            .unwrap_or_else(|| (ctx.default_implicit.clone(), active_nodes > 0));
        if tree_is_active {
            active_trees_count += 1;
        }
        let raw_root_title = topo
            .index_by_id
            .get(tree_id)
            .map(|&i| ctx.tasks[i].snapshot.title.clone())
            .unwrap_or_else(|| tree_id.clone());
        let sem_root_title = semantic_title_by_id
            .get(tree_id)
            .cloned()
            .unwrap_or_else(|| raw_root_title.clone());
        let root_badges = record_badges_by_id.get(tree_id).cloned().unwrap_or_default();
        let node_ids_list: Vec<String> = tree_idxs
            .iter()
            .map(|&i| ctx.tasks[i].snapshot.task_id.clone())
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
            "totalNodes": tree_idxs.len(),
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
            .unwrap_or(if e.is_dependency {
                "dependency_waiting"
            } else {
                "decomposition"
            });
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

    let dead_node_ids_in_scope: Vec<String> = topo
        .scoped_indices
        .iter()
        .filter(|&&i| topo.computed[&ctx.tasks[i].snapshot.task_id].dead_producer)
        .map(|&i| ctx.tasks[i].snapshot.task_id.clone())
        .collect();

    let audit_tasks_map: HashMap<String, TaskSnapshot> = ctx
        .tasks
        .iter()
        .map(|pt| (pt.snapshot.task_id.clone(), pt.snapshot.clone()))
        .collect();
    let audit_view = s11_dead_upstream_audit_projection()
        .run(
            &DeadUpstreamAuditProjectionContext {
                tasks: &audit_tasks_map,
                active_ids: &ctx.active_set,
            },
            DeadUpstreamAuditProjectionRequest {
                project_id: ctx.project_id.clone(),
                dead_node_ids: dead_node_ids_in_scope,
            },
        )
        .ok();
    let project_audit_projection: Option<Value> = audit_view
        .as_ref()
        .and_then(|v| v.project_audit.as_ref())
        .map(|p| json!(p));

    // Index incoming/outgoing edges once in $O(E)$ instead of $O(V \cdot E)$ repeated scans.
    let mut in_edges_by_id: HashMap<&str, Vec<&RawExecutionGraphEdge>> = HashMap::new();
    let mut out_edges_by_id: HashMap<&str, Vec<&RawExecutionGraphEdge>> = HashMap::new();
    for edge in &raw_edges {
        in_edges_by_id.entry(edge.to.as_str()).or_default().push(edge);
        out_edges_by_id.entry(edge.from.as_str()).or_default().push(edge);
    }

    let mut graph_nodes: Vec<Value> = Vec::with_capacity(topo.scoped_indices.len());
    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let tid = s.task_id.as_str();
        let cf = &topo.computed[tid];
        let owner = s
            .current_owner
            .as_deref()
            .or(s.agent_key.as_deref())
            .unwrap_or(&ctx.default_implicit);
        let in_edges = in_edges_by_id.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let out_edges = out_edges_by_id.get(tid).map(Vec::as_slice).unwrap_or(&[]);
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
            let sat = topo
                .dep_edges_meta
                .get(&(dep_id.clone(), s.task_id.clone()))
                .is_some_and(|(ok, _)| *ok);
            if sat {
                upstream_satisfied += 1;
            } else {
                let label = semantic_title_by_id
                    .get(dep_id)
                    .cloned()
                    .or_else(|| ctx.snaps_by_id.get(dep_id).map(|ds| ds.title.clone()))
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
        })?;

        let parent_in_scope = s
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && topo.scoped_ids.contains(*p));

        graph_nodes.push(json!({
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
            "deadUpstreamAudit": audit_view.as_ref().and_then(|v| v.node_audits.get(tid)).map(|p| json!(p)),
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
        }));
    }

    let project_global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
        has_dead_nodes: total_dead_nodes > 0,
        has_waiting_nodes: total_waiting_nodes > 0,
        has_review_nodes: total_review_nodes > 0,
        has_active_nodes: total_active_nodes > 0,
        all_succeeded: all_trees_succeeded,
    })?;

    let global_summary = json!({
        "globalStatus": project_global_dec.status.as_str(),
        "globalStatusLabel": project_global_dec.label,
        "globalStatusBadgeCls": project_global_dec.badge_cls,
        "activeTrees": active_trees_count,
        "totalTrees": tree_summaries.len(),
        "doneNodes": total_done_nodes,
        "totalNodes": topo.scoped_indices.len(),
        "waitingNodes": total_waiting_nodes,
        "deadNodes": total_dead_nodes,
        "bottleneckTaskId": primary_bottleneck.as_ref().map(|(_, id, _, _)| id.clone()),
        "bottleneckTitle": primary_bottleneck.as_ref().map(|(_, _, t, _)| t.clone()),
        "bottleneckTreeRootId": primary_bottleneck.as_ref().map(|(_, _, _, r)| r.clone()),
    });

    Ok(AdmittedProjectExecutionGraph {
        boot_graph: None,
        graph: Some(json!({
            "nodes": graph_nodes,
            "edges": graph_edges,
            "leaders": topo.leaders_json,
            "trees": tree_summaries,
            "globalSummary": global_summary,
            "deadUpstreamAudit": project_audit_projection,
        })),
    })
}

/// Compile-time wired S11 Project Center execution DAG, critical-path & dead-upstream audit chip (`S11ExecutionGraph`).
#[compile_chips(typed)]
pub fn s11_execution_graph() -> impl CompositeChip<ProjectCenterReadContext, ProjectExecutionGraphRequest, AdmittedProjectExecutionGraph, > {
    StaticChain::bind_chips(
        "S11ExecutionGraph",
        "project_execution_graph_request",
        "admitted_project_execution_graph",
        [
            Chip::new(
                "SynthesizeDecompositionAndDepEdges",
                "project_execution_graph_request",
                "synthesized_execution_topology",
                Effect::Pure,
                synthesize_decomposition_and_dep_edges,
            ),
            Chip::new(
                "ComputeCriticalPathAndAuditOverlay",
                "synthesized_execution_topology",
                "admitted_project_execution_graph",
                Effect::Pure,
                compute_critical_path_and_audit_overlay,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(
        id: &str,
        parent: Option<&str>,
        status: TaskStatus,
        sub_role: Option<SubagentRole>,
        col: ProjectCenterBoardColumn,
    ) -> ProjectCenterTaskEntry {
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "implement slice",
            "ownerEpoch": 1,
            "status": "running",
            "turnCount": 1,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T01:00:00Z",
        }))
        .unwrap();
        snap.project_id = Some("p1".into());
        snap.parent_task_id = parent.map(ToString::to_string);
        snap.agent_key = Some("p1:implicit".into());
        snap.current_owner = Some("p1:implicit".into());
        snap.creator_id = Some("p1:explicit".into());
        snap.status = status;
        snap.subagent_role = sub_role;
        ProjectCenterTaskEntry {
            snapshot: snap,
            runtime_status: if status == TaskStatus::Running {
                AgentRuntimeStatus::Busy
            } else {
                AgentRuntimeStatus::Idle
            },
            semantic_stage: "执行中".into(),
            waiting_on_timer: false,
            waiting_on_managed_exec: false,
            running_managed_exec_count: 0,
            provider_id: Some("fake".into()),
            model: Some("gpt-5".into()),
            total_tokens: 42,
            last_step_label: Some("editing".into()),
            last_activity_at: "2026-12-15T01:00:00Z".into(),
            available_operations: Vec::new(),
            awaits_review: col == ProjectCenterBoardColumn::PendingReview,
            center_column: col,
            inference_paused: false,
            approver_live: Some(true),
            approver_paused: false,
        }
    }

    #[test]
    fn all_three_s11_project_center_chips_inspect_and_share_single_pass_topology() {
        for (id, insp) in [
            ("S11ProjectOverview", s11_project_overview().inspect()),
            ("S11MemberDualStatus", s11_member_dual_status().inspect()),
            ("S11ExecutionGraph", s11_execution_graph().inspect()),
        ] {
            assert_eq!(insp.graph.id, id);
            assert!(insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
            pipeline_runtime::graph_topology(&insp.graph).unwrap();
        }

        let root = mk_entry(
            "root-1",
            None,
            TaskStatus::Running,
            None,
            ProjectCenterBoardColumn::InProgress,
        );
        let mut worker = mk_entry(
            "worker-1",
            Some("root-1"),
            TaskStatus::Succeeded,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::Done,
        );
        worker.snapshot.delivery_outcome = Some(DeliveryOutcome::VerifiedDelivered);

        let active_set: HashSet<String> = ["root-1".to_string()].into_iter().collect();
        let live_map: HashMap<String, bool> = [
            ("p1:explicit".to_string(), true),
            ("p1:implicit".to_string(), true),
        ]
        .into_iter()
        .collect();

        let mut ctx = ProjectCenterReadContext::new(
            "p1".into(),
            "Project One".into(),
            "p1:explicit".into(),
            None,
            false,
            12,
            0,
            50,
            0,
            12,
            active_set,
            live_map,
            vec![root, worker],
            Vec::new(),
            Some(("Goal A".into(), "REQUIREMENTS.md".into())),
        );
        let visible = ctx.visible_deliverable_targets(true, true);
        assert!(visible.iter().any(|(id, _)| id == "worker-1"));
        ctx.deliverables_by_task_id
            .insert("worker-1".into(), (Some("# Report".into()), true));

        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                    include_board: true,
                },
            )
            .unwrap();
        let ov_val = ov.overview.as_ref().unwrap();
        assert_eq!(ov_val["goal"]["title"], "Goal A");
        assert_eq!(ov_val["kpis"]["inProgress"], 1);
        let exec_now = ov_val["executingNow"].as_array().unwrap();
        assert_eq!(exec_now.len(), 1);
        assert_eq!(exec_now[0]["isRuntimeBusy"], true);
        assert_eq!(exec_now[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        let work_goals = ov_val["workGoals"].as_array().unwrap();
        assert_eq!(work_goals.len(), 1);
        assert_eq!(work_goals[0]["hasBusyNode"], true);
        assert_eq!(work_goals[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        let rbp = ov_val["tieredOverview"]["runningByProject"].as_array().unwrap();
        assert_eq!(rbp.len(), 1);
        assert_eq!(rbp[0]["hasBusyNode"], true);
        assert_eq!(rbp[0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        assert_eq!(rbp[0]["activeTasks"][0]["isRuntimeBusy"], true);
        assert_eq!(rbp[0]["activeTasks"][0]["lastActivityAt"], "2026-12-15T01:00:00Z");
        assert_eq!(ov.board.as_ref().unwrap()["counts"]["all"], 2);

        let mem = s11_member_dual_status()
            .run(&ctx, ProjectMemberStatusRequest::default())
            .unwrap();
        assert_eq!(mem.members["management"].as_array().unwrap().len(), 2);
        assert_eq!(mem.members["execution"].as_array().unwrap().len(), 1);

        let gr = s11_execution_graph()
            .run(
                &ctx,
                ProjectExecutionGraphRequest {
                    include_full_graph: true,
                    boot_check: false,
                },
            )
            .unwrap();
        let graph = gr.graph.unwrap();
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
        assert_eq!(graph["trees"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn overview_retires_superseded_failed_reviewer_and_projects_live_parent_progress() {
        let mut root = mk_entry(
            "root-lead",
            None,
            TaskStatus::Running,
            None,
            ProjectCenterBoardColumn::InProgress,
        );
        root.snapshot.title = "Leader task".into();
        root.runtime_status = AgentRuntimeStatus::Busy;
        root.last_activity_at = "2026-12-16T08:05:00Z".into();

        // Older failed Reviewer-R2 under root-lead (created first)
        let mut r2_failed = mk_entry(
            "rev-r2",
            Some("root-lead"),
            TaskStatus::Failed,
            Some(SubagentRole::Reviewer),
            ProjectCenterBoardColumn::Done,
        );
        r2_failed.snapshot.title = "Reviewer-R2".into();
        r2_failed.snapshot.created_at = "2026-12-16T07:50:00Z".into();

        // Newer running Reviewer-R3 under root-lead -> supersedes rev-r2!
        let mut r3_running = mk_entry(
            "rev-r3",
            Some("root-lead"),
            TaskStatus::Running,
            Some(SubagentRole::Reviewer),
            ProjectCenterBoardColumn::InProgress,
        );
        r3_running.snapshot.title = "Reviewer-R3".into();
        r3_running.snapshot.created_at = "2026-12-16T08:00:00Z".into();

        // Unsuperseded failed worker under running root-lead -> stays visible with live parent progress!
        let mut w_failed = mk_entry(
            "worker-err",
            Some("root-lead"),
            TaskStatus::Failed,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::Done,
        );
        w_failed.snapshot.title = "Worker slice".into();
        w_failed.snapshot.created_at = "2026-12-16T07:55:00Z".into();

        let active_set = HashSet::from(["root-lead".to_string(), "rev-r3".to_string()]);
        let live_map = HashMap::from([("p1:implicit".to_string(), true)]);
        let ctx = ProjectCenterReadContext::new(
            "p1".into(),
            "Project One".into(),
            "p1:explicit".into(),
            None,
            false,
            1,
            0,
            50,
            0,
            1,
            active_set,
            live_map,
            vec![root, r2_failed, r3_running, w_failed],
            Vec::new(),
            None,
        );
        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                    include_board: false,
                },
            )
            .unwrap()
            .overview
            .unwrap();
        let urgent = ov["tieredOverview"]["urgent"].as_array().unwrap();
        assert!(
            !urgent.iter().any(|u| u["sourceTaskId"] == "rev-r2"),
            "superseded failed Reviewer-R2 must be retired from urgent list: {urgent:?}"
        );
        let worker_urgent = urgent
            .iter()
            .find(|u| u["sourceTaskId"] == "worker-err")
            .expect("unsuperseded failed worker should appear with live parent progress");
        assert_eq!(worker_urgent["internalProgress"]["state"], "in_progress");
        assert_eq!(
            worker_urgent["internalProgress"]["lastActivityAt"],
            "2026-12-16T08:05:00Z"
        );
    }

    #[test]
    fn overview_exposes_project_task_hierarchy_and_interactive_agent_labels() {
        let mut root = mk_entry(
            "root-1",
            None,
            TaskStatus::Waiting,
            None,
            ProjectCenterBoardColumn::Pending,
        );
        root.snapshot.title = "主任务：单入口门户构建".into();
        root.snapshot.current_owner = Some("p1:explicit".into());

        let mut child_review = mk_entry(
            "child-rev-1",
            Some("root-1"),
            TaskStatus::ReadyForReview,
            Some(SubagentRole::Worker),
            ProjectCenterBoardColumn::PendingReview,
        );
        child_review.snapshot.title = "**背景**：等待最终验收日志完整落盘".into();
        child_review.snapshot.agent_key = Some("p1:explicit".into());
        child_review.snapshot.current_owner = Some("p1:explicit".into());

        let ctx = ProjectCenterReadContext::new(
            "global".into(),
            "全局 (CEO)".into(),
            "global:ceo".into(),
            None,
            false,
            1,
            0,
            50,
            0,
            1,
            HashSet::new(),
            HashMap::from([("p1:explicit".into(), false)]),
            vec![root, child_review],
            Vec::new(),
            None,
        )
        .with_scope_metadata(
            "local".into(),
            HashMap::from([("p1".into(), "Jetson".into())]),
            Vec::new(),
            1,
        );

        let ov = s11_project_overview()
            .run(
                &ctx,
                ProjectOverviewRequest {
                    include_overview: true,
                    include_board: false,
                },
            )
            .unwrap()
            .overview
            .unwrap();
        let urgent = ov["tieredOverview"]["urgent"].as_array().unwrap();
        let item = urgent
            .iter()
            .find(|u| u["sourceTaskId"] == "child-rev-1")
            .expect("ready_for_review item must appear in urgent list");
        assert_eq!(item["sourceProjectName"], "Jetson");
        assert_eq!(item["rootTaskId"], "root-1");
        assert_eq!(item["rootTaskTitle"], "主任务：单入口门户构建");
        assert_eq!(item["parentTaskId"], "root-1");
        assert_eq!(item["displayTitle"], "背景：等待最终验收日志完整落盘");
        let actor_label = item["internalProgress"]["actorLabel"].as_str().unwrap();
        assert_eq!(actor_label, "Jetson · 交互 Agent");
        let handler_label = item["actionGuidance"]["handlerLabel"].as_str().unwrap();
        assert!(handler_label.contains("交互 Agent"), "{handler_label}");
        assert!(!handler_label.contains("显式"), "{handler_label}");
    }
}
