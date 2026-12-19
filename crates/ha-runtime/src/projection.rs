use super::*;
use ha_operators::subjects::s11_runtime_projection_plan::{
    advance_task_real_progress_stats, build_chat_message_record,
    normalize_non_waiting_task_owner, plan_task_conclusion_chat_append,
    project_enabled_provider_pool_json, resolve_projected_task_semantic_stage,
    rewind_shared_main_journal_entries, s11_callchain_stall_and_live_stats_plan,
    s11_chat_journal_fold_and_dedupe_plan, s11_session_rollback_and_rerun_plan,
    select_post_cutoff_child_archives, should_retain_task_after_timeline_cutoff,
    strip_zero_width_and_trim as strip_zero_width_and_trim_pure,
    synthesize_agent_sessions_summary_json, synthesize_scope_status_json,
    synthesize_unified_board_lanes_json, CallChainStallPlanContext, CallChainStallPlanRequest,
    ChatJournalFoldPlanContext, ChatJournalFoldPlanRequest, ScopeProjectedTaskRef,
    SessionRollbackPlanContext, SessionRollbackPlanRequest,
    DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE, DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
};
use ha_types::DEFAULT_CEO_AGENT_KEY;
use pipeline_runtime::ontology::CompositeChip;
use std::path::PathBuf;

pub use ha_operators::subjects::s11_projection::ProjectCenterOptions;
pub use ha_types::{
    AgentNode, CallChainStallDiagnosis, FoldedChatSnapshot, ProjectNode, TaskConclusionMeta,
    TaskLiveStats, WorkspaceNode, WorkspaceRegistry,
};

pub const DEFAULT_STALL_SUSPECT_SECS: u64 =
    DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.default_stall_suspect_secs;

#[derive(Debug, Clone)]
pub(crate) struct DeliverableMemoEntry {
    pub(crate) updated_at: String,
    pub(crate) owner_epoch: u64,
    pub(crate) journal_stamp: Option<(u64, u128)>,
    pub(crate) report_stamp: Option<(u64, u128)>,
    pub(crate) deliverable_content: Option<String>,
    pub(crate) full_content_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    #[serde(flatten)]
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
    #[serde(default)]
    pub waiting_on_timer: bool,
    #[serde(default)]
    pub waiting_on_managed_exec: bool,
    #[serde(default)]
    pub running_managed_exec_count: usize,
    #[serde(default)]
    pub live_stats: TaskLiveStats,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_activity_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_execution_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_diagnosis: Option<CallChainStallDiagnosis>,
    pub board_lane: ha_operators::fsm::BoardLane,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_operations: Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_advice: Option<crate::ApprovalAuditAdvice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_effective_status: Option<TaskStatus>,
    #[serde(default)]
    pub tree_descendant_count: usize,
    #[serde(default)]
    pub tree_live_descendant_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributed_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributed_agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<ha_types::TaskMilestoneProjection>,
}

#[derive(Debug, Clone, Copy, Default)]
struct DescendantSummary {
    total: usize,
    live: usize,
    has_waiting_human: bool,
    has_blocked_waiting_human: bool,
    has_live_auditor: bool,
    has_live_reviewer: bool,
    has_rejected_reviewer: bool,
}

impl DescendantSummary {
    #[inline]
    fn fold_child(
        &mut self,
        st: &crate::RuntimeState,
        child: &TaskSnapshot,
        child_sub: DescendantSummary,
    ) {
        let eff = KernelRuntime::effective_task_status_in_state(st, child);
        let is_live = ha_operators::status_projection_op::is_live_task_status(eff);
        let waiting_human = is_human_approval_required_in_state(st, child);
        self.total += 1 + child_sub.total;
        self.live += usize::from(is_live) + child_sub.live;
        self.has_waiting_human |= waiting_human || child_sub.has_waiting_human;
        self.has_blocked_waiting_human |=
            (waiting_human && eff == TaskStatus::Blocked) || child_sub.has_blocked_waiting_human;
        self.has_live_auditor |= (is_live
            && child.subagent_role == Some(ha_types::SubagentRole::Auditor))
            || child_sub.has_live_auditor;
        self.has_live_reviewer |= (is_live
            && child.subagent_role == Some(ha_types::SubagentRole::Reviewer))
            || child_sub.has_live_reviewer;
        self.has_rejected_reviewer |=
            is_rejected_reviewer_task_in_state(st, child) || child_sub.has_rejected_reviewer;
    }
}

fn summarize_descendants_bfs(
    st: &crate::RuntimeState,
    root_id: &str,
    children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
) -> DescendantSummary {
    let mut summary = DescendantSummary::default();
    let mut queue = std::collections::VecDeque::new();
    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(root_id);
    queue.push_back(root_id);
    while let Some(cur) = queue.pop_front() {
        if let Some(children) = children_by_parent.get(cur) {
            for child in children {
                if seen.insert(child.task_id.as_str()) {
                    summary.fold_child(st, child, DescendantSummary::default());
                    queue.push_back(child.task_id.as_str());
                }
            }
        }
    }
    summary
}

fn compute_descendant_summary_memo<'a>(
    st: &crate::RuntimeState,
    node_id: &'a str,
    children_by_parent: &HashMap<&'a str, Vec<&'a TaskSnapshot>>,
    state: &mut HashMap<&'a str, u8>,
    memo: &mut HashMap<&'a str, Option<DescendantSummary>>,
) -> Option<DescendantSummary> {
    match state.get(node_id).copied() {
        Some(2) => return memo.get(node_id).copied().flatten(),
        Some(1) => return None, // Cycle detected: caller falls back to cycle-safe BFS
        _ => {}
    }
    state.insert(node_id, 1);
    let mut summary = DescendantSummary::default();
    if let Some(children) = children_by_parent.get(node_id) {
        for child in children {
            let cid = child.task_id.as_str();
            let Some(child_sub) =
                compute_descendant_summary_memo(st, cid, children_by_parent, state, memo)
            else {
                state.insert(node_id, 2);
                memo.insert(node_id, None);
                return None;
            };
            summary.fold_child(st, child, child_sub);
        }
    }
    state.insert(node_id, 2);
    memo.insert(node_id, Some(summary));
    Some(summary)
}

fn resolve_descendant_summary<'a>(
    st: &crate::RuntimeState,
    node_id: &'a str,
    children_by_parent: &HashMap<&'a str, Vec<&'a TaskSnapshot>>,
    state: &mut HashMap<&'a str, u8>,
    memo: &mut HashMap<&'a str, Option<DescendantSummary>>,
) -> DescendantSummary {
    if !children_by_parent.contains_key(node_id) {
        return DescendantSummary::default();
    }
    compute_descendant_summary_memo(st, node_id, children_by_parent, state, memo)
        .unwrap_or_else(|| summarize_descendants_bfs(st, node_id, children_by_parent))
}

fn is_human_approval_required_in_state(st: &crate::RuntimeState, snap: &TaskSnapshot) -> bool {
    let eff = KernelRuntime::effective_task_status_in_state(st, snap);
    if !ha_operators::status_projection_op::is_attention_task_status(eff) {
        return false;
    }
    if snap.archived
        || matches!(
            snap.task_category,
            ha_types::TaskCategory::DesignMember
                | ha_types::TaskCategory::MemoryAudit
                | ha_types::TaskCategory::SystemDiagnostic
        )
        || matches!(
            snap.subagent_role,
            Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
        )
    {
        return false;
    }
    snap.pending_approval
        .as_ref()
        .is_some_and(|a| a.requires_human && a.current_approver == "human")
}

fn has_rejected_review_receipt(snap: &TaskSnapshot) -> bool {
    snap.review_receipts
        .iter()
        .any(|r| r.verdict.eq_ignore_ascii_case("rejected"))
}

fn is_rejected_reviewer_task_in_state(st: &crate::RuntimeState, snap: &TaskSnapshot) -> bool {
    if !matches!(
        snap.subagent_role,
        Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
    ) {
        return false;
    }
    has_rejected_review_receipt(snap)
        || KernelRuntime::effective_task_status_in_state(st, snap) == TaskStatus::Failed
}

fn resolve_projected_execution_phase(
    st: &crate::RuntimeState,
    snap: &TaskSnapshot,
    desc_summary: &DescendantSummary,
    children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
) -> &'static str {
    match snap.subagent_role {
        Some(ha_types::SubagentRole::Auditor) => return "auditing",
        Some(ha_types::SubagentRole::Reviewer) => return "reviewing",
        _ => {}
    }

    if desc_summary.has_live_auditor {
        return "auditing";
    }
    if desc_summary.has_live_reviewer {
        return "reviewing";
    }

    let is_worker = snap.subagent_role == Some(ha_types::SubagentRole::Worker);
    let parent_rejected = is_worker
        && snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .is_some_and(has_rejected_review_receipt);
    let prior_sibling_rejected = is_worker
        && snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| children_by_parent.get(pid))
            .is_some_and(|siblings| {
                siblings.iter().any(|s| {
                    s.task_id != snap.task_id
                        && is_rejected_reviewer_task_in_state(st, s)
                        && (snap.created_at.is_empty()
                            || s.created_at.is_empty()
                            || s.created_at <= snap.created_at)
                })
            });

    if has_rejected_review_receipt(snap)
        || parent_rejected
        || prior_sibling_rejected
        || desc_summary.has_rejected_reviewer
    {
        return "rework";
    }
    "executing"
}

impl KernelRuntime {
    /// Project historical and live inputs through the same source rules as model assembly.
    /// Only the response copy receives display fields. Journal evidence stays intact.
    pub fn project_task_journal_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Result<Vec<ha_types::JournalEntry>, ha_types::KernelError> {
        let mut entries = self.read_task_journal_tail(task_id, max_entries);
        for entry in entries.iter_mut().filter(|entry| entry.kind == "task.input") {
            let source = crate::turn_loop::task_input_spec(entry)?;
            entry.data.insert("source".into(), json!(source.source));
            entry
                .data
                .insert("isHumanOrigin".into(), json!(source.is_human_origin));
            entry
                .data
                .insert("uiTagLabel".into(), json!(source.ui_tag_label));
        }
        Ok(entries)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.relay_handles.event_tx.subscribe()
    }

    pub fn broadcast_update(&self, kind: &str, payload: Value) {
        debug_assert!(
            ha_config::lookup_runtime_event(kind).is_some(),
            "unregistered runtime event `{kind}` missing from ha_config::RUNTIME_EVENTS_TABLE"
        );
        if ha_config::should_event_bump_tasks_version(kind) {
            self.bump_tasks_version();
        }
        let _ = self
            .relay_handles
            .event_tx
            .send(json!({ "kind": kind, "data": payload }));
    }

    /// Single Authoritative In-Memory Execution Truth (唯一内存态运行状态出口).
    pub(crate) fn effective_task_status_in_state(
        st: &crate::RuntimeState,
        t: &TaskSnapshot,
    ) -> TaskStatus {
        ha_operators::status_projection_op::resolve_effective_task_status(
            t.status,
            st.active.contains(&t.task_id),
            st.queue.iter().any(|id| id == &t.task_id),
        )
    }


    pub(crate) fn delivery_blocked_reason(&self, task: &TaskSnapshot) -> Option<String> {
        if task.archived || task.stage == Some(TaskStage::Closed) {
            return None;
        }
        self.evaluate_task_delivery_acceptance(
            &task.task_id,
            ha_operators::review_op::AcceptanceConsumer::AvailableOperations,
            task.delivery_outcome,
        )
        .into_result()
        .err()
    }

    pub(crate) fn project_task_owned(&self, effective: TaskSnapshot) -> ProjectedTask {
        self.project_tasks_batch(vec![effective])
            .into_iter()
            .next()
            .expect("project_tasks_batch preserves input length")
    }

    /// Single-pass $O(N)$ batch task projection: acquires `task_live_stats` + `state` read locks,
    /// loads `TicketLedgerIndex` ONCE, and memoizes descendant tree aggregations in $O(N)$ across
    /// the entire batch without per-task BFS allocations.
    pub(crate) fn project_tasks_batch(&self, snaps: Vec<TaskSnapshot>) -> Vec<ProjectedTask> {
        if snaps.is_empty() {
            return Vec::new();
        }
        let now_unix_ms = chrono::Utc::now().timestamp_millis();
        let ticket_idx = self.load_ticket_ledger_index();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let stats_map = self
            .task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let timer_task_ids: HashSet<&str> = st
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.as_deref())
            .collect();
        let managed_exec_counts = Self::pending_managed_exec_task_counts_in_state(&st);
        let mut known_project_ids: HashSet<String> = HashSet::new();
        let mut known_agent_keys: HashSet<String> = HashSet::new();
        for p in &st.workspaces.global_projects {
            known_project_ids.insert(p.id.clone());
            for a in &p.agents {
                known_agent_keys.insert(a.key.clone());
            }
        }
        for w in &st.workspaces.workspaces {
            for p in &w.projects {
                known_project_ids.insert(p.id.clone());
                for a in &p.agents {
                    known_agent_keys.insert(a.key.clone());
                }
            }
        }
        let mut live_children_flags: HashMap<&str, (bool, bool)> = HashMap::new();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> =
            HashMap::with_capacity(st.tasks.len() / 2);
        for child in st.tasks.values() {
            if child.archived {
                continue;
            }
            let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            children_by_parent.entry(pid).or_default().push(child);
            if matches!(
                Self::effective_task_status_in_state(&st, child),
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            ) {
                let entry = live_children_flags.entry(pid).or_insert((false, false));
                entry.0 = true;
                entry.1 |= child.subagent_role == Some(ha_types::SubagentRole::Reviewer);
            }
        }

        let mut desc_visit_state: HashMap<&str, u8> =
            HashMap::with_capacity(children_by_parent.len());
        let mut desc_memo: HashMap<&str, Option<DescendantSummary>> =
            HashMap::with_capacity(children_by_parent.len());
        for &parent_id in children_by_parent.keys() {
            let _ = compute_descendant_summary_memo(
                &st,
                parent_id,
                &children_by_parent,
                &mut desc_visit_state,
                &mut desc_memo,
            );
        }

        snaps
            .into_iter()
            .map(|mut effective| {
                let eff = Self::effective_task_status_in_state(&st, &effective);
                effective.status = eff;
                let is_active = eff == TaskStatus::Running;
                let is_queued = eff == TaskStatus::Queued;
                let running_managed_exec_count = managed_exec_counts
                    .get(&effective.task_id)
                    .copied()
                    .unwrap_or(0);
                let waiting_on_timer =
                    !is_active && timer_task_ids.contains(effective.task_id.as_str());
                let waiting_on_managed_exec = !is_active && running_managed_exec_count > 0;
                let audit_advice = st.approval_audits.get(&effective.task_id).cloned();
                normalize_non_waiting_task_owner(&mut effective);
                let is_hold_state = matches!(
                    effective.status,
                    TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
                );
                let runtime_status =
                    ha_operators::subjects::s11_projection::project_task_runtime_status(
                        is_active,
                        waiting_on_timer || waiting_on_managed_exec,
                        is_queued,
                        is_hold_state,
                    )
                    .expect("TASK_RUNTIME_STATUS_PROJECTION_TABLE covers all combinations");
                let (eff_def_prov, eff_def_model, eff_sub_defaults) =
                    self.effective_provider_routing_for_project_in_state(
                        &st,
                        effective.project_id.as_deref(),
                    );
                let ctx = CallChainStallPlanContext {
                    tasks: &st.tasks,
                    active: &st.active,
                    queue: &st.queue,
                    stats_map: &stats_map,
                    timer_task_ids: &timer_task_ids,
                    children_by_parent: &children_by_parent,
                    snap: &effective,
                    subagent_defaults: &eff_sub_defaults,
                    provider_pool: &st.provider_pool,
                    default_provider_id: eff_def_prov.as_deref(),
                    default_model_id: eff_def_model.as_deref(),
                    fallback_endpoint_model: &self.config.default_endpoint.model,
                };
                let stall_out = s11_callchain_stall_and_live_stats_plan()
                    .run(
                        &ctx,
                        CallChainStallPlanRequest {
                            waiting_on_timer: waiting_on_timer || waiting_on_managed_exec,
                            threshold_secs: DEFAULT_STALL_SUSPECT_SECS,
                            now_unix_ms,
                        },
                    )
                    .expect("S11CallChainStallAndLiveStatsPlan is infallible");
                let (has_live_subtasks, has_live_reviewer) = live_children_flags
                    .get(effective.task_id.as_str())
                    .copied()
                    .unwrap_or((false, false));
                let is_paused = Self::is_task_inference_paused_in_state(&st, &effective);
                let engineering_delivery_blocked_reason =
                    if effective.archived || effective.stage == Some(TaskStage::Closed) {
                        None
                    } else {
                        self.evaluate_snapshot_delivery_indexed(
                            &st,
                            &children_by_parent,
                            &ticket_idx,
                            &effective,
                            ha_operators::review_op::AcceptanceConsumer::AvailableOperations,
                            effective.delivery_outcome,
                            false,
                        )
                        .into_result()
                        .err()
                    };
                let semantic_stage = resolve_projected_task_semantic_stage(
                    &effective,
                    waiting_on_timer,
                    if is_active { 0 } else { running_managed_exec_count },
                    has_live_subtasks,
                    has_live_reviewer,
                );
                let is_agent_issued = effective
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != "user")
                    .unwrap_or(false);
                let board_lane = ha_operators::fsm::classify_board_lane(&effective);
                let available_operations = ha_operators::fsm::enabled_task_operations(
                    &effective,
                    &ha_operators::fsm::TaskOpContext {
                        is_agent_issued,
                        has_live_subtasks,
                        waiting_on_timer,
                        waiting_on_managed_exec,
                        is_paused,
                        caller_role: None,
                        approval_channel: None,
                        engineering_delivery_blocked_reason,
                    },
                );
                let desc_summary = if let Some(parent_key) = children_by_parent
                    .get_key_value(effective.task_id.as_str())
                    .map(|(&k, _)| k)
                {
                    resolve_descendant_summary(
                        &st,
                        parent_key,
                        &children_by_parent,
                        &mut desc_visit_state,
                        &mut desc_memo,
                    )
                } else {
                    DescendantSummary::default()
                };
                let tree_descendant_count = desc_summary.total;
                let tree_live_descendant_count = desc_summary.live;
                let tree_effective_status =
                    if ha_operators::status_projection_op::is_live_task_status(effective.status)
                        || tree_live_descendant_count > 0
                    {
                        TaskStatus::Running
                    } else if is_human_approval_required_in_state(&st, &effective)
                        || desc_summary.has_waiting_human
                    {
                        if effective.status == TaskStatus::Blocked
                            || desc_summary.has_blocked_waiting_human
                        {
                            TaskStatus::Blocked
                        } else {
                            TaskStatus::Waiting
                        }
                    } else {
                        effective.status
                    };
                let execution_phase = resolve_projected_execution_phase(
                    &st,
                    &effective,
                    &desc_summary,
                    &children_by_parent,
                )
                .to_string();
                let target_path = effective
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.kind == ha_types::ApprovalKind::Permission)
                    .and_then(|a| ha_operators::tool_ops::extract_outside_workspace_path(&a.reason));
                let (attributed_project_id, attributed_agent_key) =
                    ha_operators::status_projection_op::attribute_task_scope(
                        &effective,
                        &known_project_ids,
                        &known_agent_keys,
                    );
                let milestone = ha_operators::subjects::s11_session_live_projection::s11_subagent_milestone_plan()
                    .run(
                        &ha_operators::subjects::s11_session_live_projection::SubagentMilestonePlanContext {
                            snap: &effective,
                            live_stats: &stall_out.live_stats,
                            stall_diagnosis: stall_out.stall_diagnosis.as_ref(),
                            semantic_stage: &semantic_stage,
                        },
                        ha_operators::subjects::s11_session_live_projection::SubagentMilestonePlanRequest {
                            has_live_reviewer,
                            waiting_on_timer: waiting_on_timer || waiting_on_managed_exec,
                            summary_max_chars: 260,
                        },
                    )
                    .ok();
                ProjectedTask {
                    snapshot: effective,
                    runtime_status,
                    semantic_stage,
                    waiting_on_timer,
                    waiting_on_managed_exec,
                    running_managed_exec_count: if is_active { 0 } else { running_managed_exec_count },
                    live_stats: stall_out.live_stats,
                    last_activity_at: stall_out.last_activity_at,
                    last_execution_at: stall_out.last_execution_at,
                    stall_diagnosis: stall_out.stall_diagnosis,
                    board_lane,
                    available_operations,
                    audit_advice,
                    target_path,
                    execution_phase: Some(execution_phase),
                    tree_effective_status: Some(tree_effective_status),
                    tree_descendant_count,
                    tree_live_descendant_count,
                    attributed_project_id: Some(attributed_project_id),
                    attributed_agent_key: Some(attributed_agent_key),
                    milestone,
                }
            })
            .collect()
    }

    pub fn record_task_live_tool_step(
        &self,
        task_id: &str,
        event_kind: &str,
        succeeded: Option<bool>,
        event_ts: &str,
        step: ha_types::LiveToolStep,
        formatted_label: &str,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, succeeded);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            ha_operators::subjects::s11_session_live_projection::advance_task_live_tool_step(
                entry,
                step,
                3,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
                formatted_label,
            );
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                None,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_activity_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn record_task_real_progress(
        &self,
        task_id: &str,
        event_kind: &str,
        succeeded: Option<bool>,
        event_ts: &str,
        step_label: Option<&str>,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, succeeded);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                step_label,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_activity_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn record_task_execution_activity(
        &self,
        task_id: &str,
        event_kind: &str,
        event_ts: &str,
        step_label: Option<&str>,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, None);
        let is_execution_activity = ha_operators::fsm::is_execution_activity_event(event_kind);
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            advance_task_real_progress_stats(
                entry,
                is_progress,
                is_execution_activity,
                event_ts,
                step_label,
                DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
            );
            entry.last_execution_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
    }

    pub(crate) fn attach_live_activity_fields(&self, task_id: &str, payload: &mut Value) {
        if let Some(ls) = self.snapshot_task_live_stats(task_id) {
            if let Some(ref ts) = ls.last_activity_at {
                payload["lastActivityAt"] = Value::String(ts.clone());
            }
            if let Some(ref ts) = ls.last_execution_at {
                payload["lastExecutionAt"] = Value::String(ts.clone());
            }
            payload["liveStats"] = json!(ls);
        }
    }

    pub(crate) fn snapshot_task_live_stats(&self, task_id: &str) -> Option<TaskLiveStats> {
        self.task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .cloned()
    }

    pub(crate) fn note_task_live_step_label(&self, task_id: &str, step_label: &str) {
        let trimmed = step_label.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        entry.last_step_label = Some(
            trimmed
                .chars()
                .take(DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars)
                .collect(),
        );
    }

    pub(crate) fn note_task_live_endpoint(&self, task_id: &str, provider_id: &str, model: &str) {
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        if !provider_id.trim().is_empty() {
            entry.provider_id = Some(provider_id.trim().to_string());
        }
        if !model.trim().is_empty() {
            entry.model = Some(model.trim().to_string());
            entry.last_step_label = Some(format!("等待模型推理（{}）", model.trim()));
        }
    }

    pub(crate) fn note_task_live_tool_calls(&self, task_id: &str, count: u64) {
        if count == 0 {
            return;
        }
        {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            entry.tool_calls = entry.tool_calls.saturating_add(count);
        }
        self.bump_tasks_version();
    }

    pub fn compute_callchain_activity_and_stall_at(
        &self,
        snap: &TaskSnapshot,
        waiting_on_timer: bool,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> (String, Option<CallChainStallDiagnosis>) {
        let stats_map = self
            .task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let st = self.read_state();
        let mut timer_task_ids: HashSet<&str> = st
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.as_deref())
            .collect();
        for job in st.managed_exec_jobs.values() {
            if job.status == ha_types::ManagedExecStatus::Running || !job.delivered {
                timer_task_ids.insert(job.task_id.as_str());
            }
        }
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for child in st.tasks.values() {
            if let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(child);
            }
        }
        let (eff_def_prov, eff_def_model, eff_sub_defaults) = self
            .effective_provider_routing_for_project_in_state(&st, snap.project_id.as_deref());
        let ctx = CallChainStallPlanContext {
            tasks: &st.tasks,
            active: &st.active,
            queue: &st.queue,
            stats_map: &stats_map,
            timer_task_ids: &timer_task_ids,
            children_by_parent: &children_by_parent,
            snap,
            subagent_defaults: &eff_sub_defaults,
            provider_pool: &st.provider_pool,
            default_provider_id: eff_def_prov.as_deref(),
            default_model_id: eff_def_model.as_deref(),
            fallback_endpoint_model: &self.config.default_endpoint.model,
        };
        let out = s11_callchain_stall_and_live_stats_plan()
            .run(
                &ctx,
                CallChainStallPlanRequest {
                    waiting_on_timer,
                    threshold_secs,
                    now_unix_ms: now.timestamp_millis(),
                },
            )
            .expect("S11CallChainStallAndLiveStatsPlan is infallible");
        (out.last_activity_at, out.stall_diagnosis)
    }

    /// Builds runtime metadata without iterating or projecting any task list (`O(1)`).
    pub fn runtime_status_without_tasks(&self) -> Value {
        let def = &self.config.default_endpoint;
        let (active_count, queued_count, default_id, providers) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut oauth_map = HashMap::new();
            for e in st.provider_pool.values() {
                if e.enabled && e.kind == "codex-oauth" {
                    oauth_map.insert(e.id.clone(), self.codex_oauth_status(&e.id).authorized);
                }
            }
            let (def_id, list) = project_enabled_provider_pool_json(
                &st.provider_pool,
                st.default_provider_id.as_deref(),
                def.protocol,
                &def.model,
                &oauth_map,
            );
            (st.active.len(), st.queue.len(), def_id, list)
        };
        json!({
            "ok": true,
            "engine": "rust",
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "activeCount": active_count,
            "queuedCount": queued_count,
            "maxConcurrent": self.config.max_concurrent_tasks,
            "maxConcurrentTasks": self.config.max_concurrent_tasks,
            "contextWindowTokens": self.config.context_window_tokens,
            "sandboxMode": self.config.sandbox.mode,
            "playgroundDir": self.playground_dir().display().to_string(),
            "saveSuccessLogs": self.save_success_logs_enabled(),
            "busyInputMode": self.busy_input_mode(),
            "memoryAuditTriggerMode": self.memory_audit_trigger_mode(),
            "defaultProvider": default_id,
            "defaultModel": def.model,
            "providers": providers,
            "startupGate": self.get_startup_inference_gate(),
            "pauseState": self.get_inference_pause_state(),
            "topology": self.get_runtime_topology(),
            "patrolJobs": self.project_patrol_jobs_for_overview(None),
        })
    }

    pub fn runtime_status(&self) -> Value {
        let mut status = self.runtime_status_without_tasks();
        let tasks: Vec<ProjectedTask> = self
            .list_tasks(None)
            .into_iter()
            .map(|mut pt| {
                ha_operators::projection_op::compact_snapshot_for_list(&mut pt.snapshot);
                pt
            })
            .collect();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("tasks".into(), json!(tasks));
        }
        status
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let effective_caller = if caller_agent_key.trim().is_empty() {
            DEFAULT_CEO_AGENT_KEY
        } else {
            caller_agent_key.trim()
        };
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::ScopeStatus,
            effective_caller,
            project_id,
            false,
        );
        let admitted = pipeline_runtime::ontology::CompositeChip::run(&ha_operators::subjects::s11_projection::s11_board_projection(), &ctx, req)
            .expect("ScopeStatus projection admission must succeed for non-empty caller");
        let scoped_project_id = admitted.scoped_project.as_ref().map(|p| p.as_str());
        let tasks = self.list_tasks(scoped_project_id);
        self.render_scope_status_from_admitted(caller_agent_key, &admitted, &tasks)
    }

    fn render_scope_status_from_admitted(
        &self,
        caller_agent_key: &str,
        admitted: &ha_types::AdmittedBoardProjection,
        tasks: &[ProjectedTask],
    ) -> Value {
        let scoped_project_id = admitted.scoped_project.as_ref().map(|p| p.as_str());
        let (global_busy, active_snapshot, qset, proj_meta, workspaces_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let meta = scoped_project_id.and_then(|pid| {
                st.workspaces
                    .global_projects
                    .iter()
                    .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                    .find(|p| p.id == pid)
                    .map(|p| json!({ "id": p.id, "name": p.name, "cwd": p.cwd }))
            });
            (
                st.active.len(),
                st.active.clone(),
                st.queue.iter().cloned().collect::<HashSet<String>>(),
                meta,
                st.workspaces.workspaces.clone(),
            )
        };
        let effective_global_max = self.effective_max_concurrency().max(2);
        let available_slots = effective_global_max.saturating_sub(global_busy);
        let scoped: HashMap<String, TaskSnapshot> = tasks
            .iter()
            .map(|t| (t.snapshot.task_id.clone(), t.snapshot.clone()))
            .collect();
        let scoped_active: HashSet<String> = active_snapshot
            .iter()
            .filter(|id| scoped.contains_key(*id))
            .cloned()
            .collect();
        let scoped_qset: HashSet<String> = qset
            .iter()
            .filter(|id| scoped.contains_key(*id))
            .cloned()
            .collect();
        let dag_summary =
            json!(ha_operators::dag_sched_op::summarize_dag_state(&scoped, &scoped_active));
        let diagnosis = json!(ha_operators::dag_sched_op::diagnose_manager_scope(
            &scoped,
            &scoped_active,
            &scoped_qset,
            available_slots,
        ));
        let refs: Vec<ScopeProjectedTaskRef<'_>> = tasks
            .iter()
            .map(|t| ScopeProjectedTaskRef {
                snapshot: &t.snapshot,
                runtime_status: t.runtime_status,
                semantic_stage: &t.semantic_stage,
                last_activity_at: &t.last_activity_at,
                last_execution_at: &t.last_execution_at,
                available_operations_json: Value::Null,
            })
            .collect();
        synthesize_scope_status_json(
            caller_agent_key,
            admitted,
            &refs,
            proj_meta,
            &workspaces_snapshot,
            dag_summary,
            diagnosis,
            self.config.max_concurrent_tasks,
            effective_global_max,
            global_busy,
            self.config.context_window_tokens,
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        )
    }

    pub fn unified_state_snapshot(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        self.unified_state_snapshot_opts(caller_agent_key, project_id, true)
    }

    pub fn unified_state_snapshot_opts(
        &self,
        caller_agent_key: &str,
        project_id: Option<&str>,
        include_tickets: bool,
    ) -> Value {
        let effective_caller = if caller_agent_key.trim().is_empty() {
            DEFAULT_CEO_AGENT_KEY
        } else {
            caller_agent_key.trim()
        };
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::UnifiedStateSnapshot,
            effective_caller,
            project_id,
            include_tickets,
        );
        let admitted = pipeline_runtime::ontology::CompositeChip::run(&ha_operators::subjects::s11_projection::s11_board_projection(), &ctx, req)
            .expect("UnifiedStateSnapshot projection admission must succeed");
        let scoped_project_id = admitted.scoped_project.as_ref().map(|p| p.as_str());
        let s11_by_id: HashMap<&str, &ha_types::ProjectedTaskBoardFacts> = admitted
            .projected_tasks
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();
        let tasks = self.list_tasks(scoped_project_id);
        let scope = self.render_scope_status_from_admitted(caller_agent_key, &admitted, &tasks);
        let tickets: Vec<Value> = if admitted.include_tickets {
            let raw_tickets = self.list_structured_tickets(scoped_project_id);
            let live_task_ids: HashSet<String> = tasks
                .iter()
                .filter(|t| {
                    s11_by_id
                        .get(t.snapshot.task_id.as_str())
                        .is_some_and(|f| f.is_in_flight)
                })
                .map(|t| t.snapshot.task_id.clone())
                .collect();
            raw_tickets
                .iter()
                .map(|t| self.project_ticket_with_ops(t, &live_task_ids))
                .collect()
        } else {
            Vec::new()
        };
        let approvals = self.list_pending_approvals_for_agent(Some(caller_agent_key));
        let refs: Vec<ScopeProjectedTaskRef<'_>> = tasks
            .iter()
            .map(|t| ScopeProjectedTaskRef {
                snapshot: &t.snapshot,
                runtime_status: t.runtime_status,
                semantic_stage: &t.semantic_stage,
                last_activity_at: &t.last_activity_at,
                last_execution_at: &t.last_execution_at,
                available_operations_json: json!(t.available_operations),
            })
            .collect();
        let lanes = synthesize_unified_board_lanes_json(
            &admitted,
            &refs,
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        );
        json!({
            "projectId": scoped_project_id,
            "agentKey": caller_agent_key,
            "scope": scope,
            "board": Value::Object(lanes),
            "tickets": tickets,
            "approvals": approvals,
            "tasks": tasks,
        })
    }

    pub fn list_agent_sessions_summary(
        &self,
        caller_agent_key: &str,
        project_id: Option<&str>,
    ) -> Value {
        let chat_count = self.read_chat_history(Some(caller_agent_key)).len();
        let agent_tasks = self.list_tasks_for_agent(Some(caller_agent_key));
        let error_slots: Vec<Value> = agent_tasks
            .iter()
            .flat_map(|t| {
                ha_operators::checkpoint_tree_op::project_abandoned_branches_json(
                    &t.snapshot.checkpoints,
                )
                .into_iter()
                .map(|mut item| {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("taskId".into(), json!(t.snapshot.task_id));
                    }
                    item
                })
            })
            .collect();
        let snaps: Vec<&TaskSnapshot> = agent_tasks.iter().map(|t| &t.snapshot).collect();
        synthesize_agent_sessions_summary_json(
            caller_agent_key,
            project_id,
            chat_count,
            error_slots,
            &snaps,
            json!(agent_tasks),
            &DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE,
        )
    }

    pub(crate) fn chat_path(&self, agent_key: Option<&str>) -> PathBuf {
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.config.data_root.join("chat").join(format!("{safe}.jsonl"))
    }

    pub(crate) fn strip_zero_width_and_trim(content: &str) -> String {
        strip_zero_width_and_trim_pure(content)
    }

    pub fn append_chat(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
    ) {
        let _ = self.append_chat_with_delivery_id(role, content, agent_key, task_id, images, None);
    }

    pub(crate) fn append_chat_with_delivery_id(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
        delivery_event_id: Option<&str>,
    ) -> Result<(), KernelError> {
        self.append_chat_with_delivery_id_and_provider(
            role,
            content,
            agent_key,
            task_id,
            images,
            delivery_event_id,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn append_chat_with_delivery_id_and_provider(
        &self,
        role: &str,
        content: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: &[ImageAttachment],
        delivery_event_id: Option<&str>,
        provider_id: Option<&str>,
    ) -> Result<(), KernelError> {
        let Some(m) = build_chat_message_record(
            role,
            content,
            task_id,
            images,
            delivery_event_id,
            provider_id,
        ) else {
            return Ok(());
        };
        self.store.append(&self.chat_path(agent_key), "chat.message", m)?;
        self.broadcast_update(
            "chat.message",
            json!({ "role": role, "agentKey": agent_key, "taskId": task_id }),
        );
        Ok(())
    }

    pub fn append_human_event_chat(
        &self,
        agent_key: &str,
        task_id: Option<&str>,
        event_card: Value,
        summary_text: &str,
    ) {
        if agent_key.trim().is_empty() {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("system".to_string()));
        m.insert("audience".into(), Value::String("human".to_string()));
        m.insert("content".into(), Value::String(summary_text.to_string()));
        m.insert("eventCard".into(), event_card);
        if let Some(tid) = task_id {
            m.insert("taskId".into(), Value::String(tid.to_string()));
        }
        if let Err(err) = self
            .store
            .append(&self.chat_path(Some(agent_key)), "chat.message", m)
        {
            eprintln!(
                "[ha-runtime][projection] failed to append human event chat.message for {agent_key} ({task_id:?}): {err}"
            );
        }
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "system",
                "audience": "human",
                "agentKey": agent_key,
                "taskId": task_id
            }),
        );
    }

    pub fn append_task_conclusion_chat_with_meta(
        &self,
        content: &str,
        agent_key: &str,
        task_id: &str,
        meta: Option<&TaskConclusionMeta>,
    ) {
        let history = self.read_chat_history(Some(agent_key));
        let Some((record, broadcast_payload)) =
            plan_task_conclusion_chat_append(content, agent_key, task_id, meta, &history)
        else {
            return;
        };
        if let Err(err) = self
            .store
            .append(&self.chat_path(Some(agent_key)), "chat.message", record)
        {
            eprintln!(
                "[ha-runtime][projection] failed to append task conclusion chat.message for {agent_key}/{task_id}: {err}"
            );
        }
        self.broadcast_update("chat.message", broadcast_payload);
    }

    pub fn fold_effective_chat_entries(
        entries: Vec<ha_types::JournalEntry>,
    ) -> Vec<ha_types::JournalEntry> {
        ha_operators::subjects::s11_runtime_projection_plan::fold_effective_chat_entries(entries)
    }

    pub fn load_folded_chat_snapshot(&self, agent_key: Option<&str>) -> Arc<FoldedChatSnapshot> {
        let path = self.chat_path(agent_key);
        let Some(stamp) = ha_store::file_stamp(&path) else {
            return Arc::new(FoldedChatSnapshot::default());
        };
        {
            let guard = self
                .projection_caches
                .chat_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_stamp, snap)) = guard.get(&path) {
                if *cached_stamp == stamp {
                    return Arc::clone(snap);
                }
            }
        }
        let raw = self.store.replay(&path);
        let ctx = ChatJournalFoldPlanContext {
            raw_entries: &raw,
            policy: &DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
        };
        let folded = s11_chat_journal_fold_and_dedupe_plan()
            .run(
                &ctx,
                ChatJournalFoldPlanRequest {
                    before_seq_cutoff: None,
                    apply_tail_window: true,
                },
            )
            .expect("S11ChatJournalFoldAndDedupePlan is infallible");
        let snap = Arc::new(folded);
        {
            let mut guard = self
                .projection_caches
                .chat_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let chat_cache_cap = if self.power_mode_config().enabled {
                32
            } else {
                DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.chat_cache_capacity
            };
            if guard.len() >= chat_cache_cap && !guard.contains_key(&path) {
                guard.clear();
            }
            guard.insert(path, (stamp, Arc::clone(&snap)));
        }
        snap
    }

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.load_folded_chat_snapshot(agent_key)
            .tail_entries
            .clone()
    }

    pub fn read_chat_history_before_seq(
        &self,
        agent_key: Option<&str>,
        before_seq: u64,
    ) -> Vec<ha_types::JournalEntry> {
        let snap = self.load_folded_chat_snapshot(agent_key);
        if snap.total_effective_len <= DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.folded_tail_window
        {
            return snap
                .tail_entries
                .iter()
                .filter(|e| e.seq < before_seq)
                .cloned()
                .collect();
        }
        let raw = self.store.replay(&self.chat_path(agent_key));
        let ctx = ChatJournalFoldPlanContext {
            raw_entries: &raw,
            policy: &DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE,
        };
        let out = s11_chat_journal_fold_and_dedupe_plan()
            .run(
                &ctx,
                ChatJournalFoldPlanRequest {
                    before_seq_cutoff: Some(before_seq),
                    apply_tail_window: true,
                },
            )
            .expect("S11ChatJournalFoldAndDedupePlan is infallible")
            .tail_entries;
        out
    }
    pub fn latest_session_boundary_ts(&self, agent_key: Option<&str>) -> Option<String> {
        self.load_folded_chat_snapshot(agent_key)
            .session_boundary_ts
            .clone()
    }

    pub fn latest_chat_timeline_cutoff_ts(&self, agent_key: Option<&str>) -> Option<String> {
        self.load_folded_chat_snapshot(agent_key)
            .timeline_cutoff_ts
            .clone()
    }

    pub fn retain_tasks_for_chat_timeline(
        &self,
        agent_key: Option<&str>,
        tasks: &mut Vec<ProjectedTask>,
    ) -> Option<String> {
        let cutoff = self.latest_chat_timeline_cutoff_ts(agent_key)?;
        tasks.retain(|pt| should_retain_task_after_timeline_cutoff(&pt.snapshot, &cutoff));
        Some(cutoff)
    }
    fn rewrite_chat_journal_where<F>(&self, agent_key: &str, keep: F) -> bool
    where
        F: Fn(&ha_types::JournalEntry) -> bool,
    {
        let path = self.chat_path(Some(agent_key));
        self.store
            .update_atomic(&path, |entries| entries.into_iter().filter(keep).collect())
            .is_ok()
    }

    pub fn remove_chat_seq(&self, agent_key: &str, seq: u64) -> bool {
        self.rewrite_chat_journal_where(agent_key, |e| e.seq != seq)
    }

    pub fn fork_chat_from_seq(&self, agent_key: &str, seq: u64) -> bool {
        self.rewrite_chat_journal_where(agent_key, |e| e.seq <= seq)
    }
    pub async fn commit_rollback_session_before_seq(
        self: &Arc<Self>,
        agent_key: &str,
        seq: u64,
        target_entry: &ha_types::JournalEntry,
    ) -> Result<Value, ha_types::KernelError> {
        if seq == 0 {
            return Err(ha_types::KernelError::Invalid("seq 必须大于 0".into()));
        }
        let chat_path = self.chat_path(Some(agent_key));
        let entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));

        let stop_res = self
            .stop_agent_cascade(agent_key, "session-rerun-rollback")
            .await;
        if stop_res.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(ha_types::KernelError::Invalid(format!(
                "回退前停止当前任务失败：{}",
                stop_res
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误")
            )));
        }

        let owned_tasks: Vec<(String, String, bool)> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.agent_key.as_deref() == Some(agent_key))
                .map(|t| {
                    (
                        t.task_id.clone(),
                        t.created_at.clone(),
                        Self::is_shared_main_session_task(t),
                    )
                })
                .collect()
        };

        let plan = {
            let st = self.read_state();
            let ctx = SessionRollbackPlanContext {
                effective_entries: &entries,
                prevalidated_target: Some(target_entry),
                explicit_input: None,
                explicit_provider_id: None,
                explicit_images: &[],
                all_tasks: &st.tasks,
                owned_tasks: &owned_tasks,
            };
            let res = s11_session_rollback_and_rerun_plan()
                .run(
                    &ctx,
                    SessionRollbackPlanRequest {
                        seq,
                        require_user_role: false,
                    },
                )
                .map_err(ha_types::KernelError::Invalid)?;
            res
        };

        let mut rollback_data = BTreeMap::new();
        rollback_data.insert("beforeSeq".into(), Value::from(seq));
        rollback_data.insert("cutoffTs".into(), Value::String(plan.cutoff_ts.clone()));
        self.store
            .append(&chat_path, "chat.rollback", rollback_data)?;

        for (tid, _, _) in &owned_tasks {
            self.clear_live_turn_context(tid);
        }

        let mut to_archive: Vec<String> = plan.initial_archive_task_ids.clone();
        let mut archived_task_ids: HashSet<String> = to_archive.iter().cloned().collect();
        let mut rewound_task_ids: Vec<String> = Vec::new();
        let mirror_window_ms = DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.mirrored_input_window_ms;

        let live_rewind_ids: Vec<String> = {
            let st = self.read_state();
            plan.shared_main_rewind_task_ids
                .iter()
                .filter(|tid| {
                    st.tasks.get(tid.as_str()).is_some_and(|s| {
                        !s.status.is_terminal() && s.stage != Some(ha_types::TaskStage::Closed)
                    })
                })
                .cloned()
                .collect()
        };
        if !live_rewind_ids.is_empty() {
            self.stop_task_set_internal(&live_rewind_ids, "session-rerun-rollback", true, true)
                .await?;
        }

        for tid in plan.shared_main_rewind_task_ids {
            let jpath = self.store.journal_path(&tid);
            let cutoff_ref = &plan.cutoff_ts;
            let content_ref = &plan.target_content;
            let kept_entries = self.store.update_atomic(&jpath, |jentries| {
                rewind_shared_main_journal_entries(
                    jentries,
                    cutoff_ref,
                    content_ref,
                    mirror_window_ms,
                )
            })?;
            if !kept_entries.iter().any(|e| e.kind == "task.created") {
                to_archive.push(tid.clone());
                archived_task_ids.insert(tid);
                continue;
            }
            if let Some(mut rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                if matches!(
                    rebuilt.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued
                ) {
                    let mut stop_data = BTreeMap::new();
                    stop_data.insert(
                        "reason".into(),
                        Value::String("session-rerun-rollback-settle".into()),
                    );
                    self.store.append(&jpath, "task.stopped", stop_data)?;
                    if let Some(settled) = self.store.rebuild_task_snapshot(&tid) {
                        rebuilt = settled;
                    }
                }
                let mut st = self.write_state();
                st.tasks.insert(tid.clone(), rebuilt);
                st.active.remove(&tid);
                st.queue.retain(|q| q != &tid);
                st.pending_requeue.remove(&tid);
            }
            rewound_task_ids.push(tid);
        }

        let rewound_set: HashSet<String> = rewound_task_ids.iter().cloned().collect();
        let child_to_archive = {
            let st = self.read_state();
            select_post_cutoff_child_archives(
                &st.tasks,
                agent_key,
                &plan.cutoff_ts,
                &archived_task_ids,
                &rewound_set,
            )
        };
        for cid in child_to_archive {
            self.clear_live_turn_context(&cid);
            if archived_task_ids.insert(cid.clone()) {
                to_archive.push(cid);
            }
        }

        if !to_archive.is_empty() {
            let need_stop: Vec<String> = {
                let st = self.read_state();
                to_archive
                    .iter()
                    .filter(|tid| {
                        st.tasks.get(tid.as_str()).is_some_and(|s| {
                            !s.status.is_terminal() && s.stage != Some(ha_types::TaskStage::Closed)
                        })
                    })
                    .cloned()
                    .collect()
            };
            if !need_stop.is_empty() {
                self.stop_task_set_internal(&need_stop, "session-rerun-rollback", true, true)
                    .await?;
            }
            for tid in &to_archive {
                self.clear_live_turn_context(tid);
                let _ = self.set_task_archived(tid, true);
            }
        }

        self.bump_tasks_version();
        self.broadcast_update(
            "chat.message",
            json!({
                "agentKey": agent_key,
                "rollbackBeforeSeq": seq,
            }),
        );
        Ok(json!({
            "ok": true,
            "agentKey": agent_key,
            "rolledBackBeforeSeq": seq,
            "keptMessages": plan.kept_count,
            "rewoundTaskIds": rewound_task_ids,
            "archivedTaskIds": archived_task_ids.into_iter().collect::<Vec<_>>(),
        }))
    }

    pub async fn rerun_session_from_seq(
        self: &Arc<Self>,
        agent_key: &str,
        seq: u64,
        input: &str,
        provider_id: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<Value, ha_types::KernelError> {
        let chat_path = self.chat_path(Some(agent_key));
        let effective_entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));
        let pre_plan = {
            let st = self.read_state();
            let ctx = SessionRollbackPlanContext {
                effective_entries: &effective_entries,
                prevalidated_target: None,
                explicit_input: Some(input),
                explicit_provider_id: provider_id,
                explicit_images: &images,
                all_tasks: &st.tasks,
                owned_tasks: &[],
            };
            let res = s11_session_rollback_and_rerun_plan()
                .run(
                    &ctx,
                    SessionRollbackPlanRequest {
                        seq,
                        require_user_role: true,
                    },
                )
                .map_err(ha_types::KernelError::Invalid)?;
            res
        };
        let trimmed = pre_plan
            .trimmed_rerun_input
            .as_deref()
            .unwrap_or_else(|| input.trim());

        let rollback = self
            .commit_rollback_session_before_seq(agent_key, seq, &pre_plan.target_entry)
            .await?;

        let prepared = self
            .prepare_chat_intake(
                trimmed,
                Some(agent_key),
                None,
                pre_plan.inherited_images,
                pre_plan.inherited_provider.as_deref(),
                None,
                None,
                Some((seq, pre_plan.target_entry.ts.as_str())),
            )
            .await?;

        let mut result = self.execute_chat_intake(prepared).await?;
        if let Some(obj) = result.as_object_mut() {
            obj.insert("rollback".into(), rollback);
            obj.insert("rolledBackBeforeSeq".into(), Value::from(seq));
        }
        Ok(result)
    }

    pub fn load_recent_error_samples(
        &self,
        limit: usize,
    ) -> Vec<ha_operators::error_sample_op::ErrorSampleIndexEntry> {
        ha_operators::error_sample_op::load_recent_error_samples(self.data_root(), limit)
    }

    pub fn load_dispatch_events(
        &self,
        root_task_id: Option<&str>,
        limit: usize,
    ) -> Vec<ha_operators::dispatch_log_op::DispatchLogEvent> {
        ha_operators::dispatch_log_op::load_dispatch_events(self.data_root(), root_task_id, limit)
    }

    pub fn inspect_workspace_instructions(
        &self,
        cwd: Option<&str>,
    ) -> ha_operators::context_op::WorkspaceInstructionsBreakdown {
        ha_operators::context_op::inspect_workspace_instructions(cwd)
    }

    pub fn authoritative_status_projection(
        &self,
    ) -> ha_operators::status_projection_op::AuthoritativeStatusProjection {
        let (ctx, req) = self.build_board_projection_inputs(
            ha_types::BoardProjectionMode::AuthoritativeStatus,
            "",
            None,
            false,
        );
        pipeline_runtime::ontology::CompositeChip::run(
            &ha_operators::subjects::s11_projection::s11_board_projection(),
            &ctx,
            req,
        )
        .expect("AuthoritativeStatus projection admission must succeed")
        .authoritative_status
    }
}


fn probe_project_requirements_goal(project_cwd: Option<&str>) -> Option<(String, String)> {
    let cwd = project_cwd.map(str::trim).filter(|s| !s.is_empty())?;
    let base = std::path::Path::new(cwd);
    for priority in 1..=ha_operators::project_center_op::requirements_doc_candidate_count() {
        let Some(cand_row) = ha_operators::project_center_op::requirements_doc_candidate(priority) else {
            continue;
        };
        let cand_path = base.join(cand_row.rel_path);
        if let Some(raw) = ha_store::read_trimmed_text_file(&cand_path) {
            if let Some(goal) =
                ha_operators::project_center_op::extract_requirements_goal_from_doc(cand_row.format, &raw)
            {
                return Some((goal, cand_path.display().to_string()));
            }
        }
    }
    None
}

impl KernelRuntime {
    pub(crate) fn build_board_projection_inputs(
        &self,
        mode: ha_types::BoardProjectionMode,
        caller_agent_key: &str,
        project_id: Option<&str>,
        include_tickets: bool,
    ) -> (ha_types::BoardProjectionContext, ha_types::BoardProjectionRequest) {
        use ha_types::{
            ActiveIntakeProjectionInput, BoardProjectionContext, BoardProjectionRequest,
        };
        let tasks_version = self.tasks_version();
        let (
            known_project_ids,
            known_agent_keys,
            active_task_ids,
            queued_task_ids,
            pending_timer_task_ids,
            pending_managed_exec_task_counts,
            active_intakes,
            tasks,
        ) = {
            let st = self.read_state();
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
            (
                known_projects,
                known_agents,
                st.active.iter().cloned().collect(),
                st.queue.iter().cloned().collect(),
                st.pending_timers.values().filter_map(|t| t.task_id.clone()).collect(),
                Self::pending_managed_exec_task_counts_in_state(&st),
                st.active_intakes
                    .values()
                    .map(|i| ActiveIntakeProjectionInput {
                        project_id: i.project_id.clone(),
                        agent_key: i.agent_key.clone(),
                    })
                    .collect(),
                st.tasks.values().cloned().collect(),
            )
        };
        let tickets = if include_tickets {
            self.list_structured_tickets(project_id)
        } else {
            Vec::new()
        };
        let ctx = BoardProjectionContext {
            tasks_version,
            known_project_ids,
            known_agent_keys,
            active_task_ids,
            queued_task_ids,
            pending_timer_task_ids,
            pending_managed_exec_task_counts,
            active_intakes,
            tasks,
            tickets,
            design_paused_count: 0,
            caller_agent_key: caller_agent_key.to_string(),
            project_id: project_id.map(ToString::to_string),
            root_task_id: None,
            viewer_agent_key: None,
            section: None,
        };
        let req = BoardProjectionRequest {
            mode,
            boot_check: false,
            include_tickets,
            history_limit: None,
            history_offset: 0,
            done_limit: None,
            done_offset: 0,
            deliverables_limit: None,
        };
        (ctx, req)
    }

    fn resolve_deliverable_content_and_availability(
        &self,
        snap: &TaskSnapshot,
        report_path: Option<&str>,
        project_cwd: &str,
    ) -> (Option<String>, bool) {
        let real_report_file = report_path.and_then(|rp| {
            ha_store::resolve_existing_report_file(
                rp,
                snap.workspace_cwd.as_deref(),
                project_cwd,
                &self.config.data_root,
            )
        });
        let real_report_exists = real_report_file.is_some();
        let report_stamp = real_report_file.as_deref().and_then(ha_store::file_stamp);
        let journal_path = self.store.journal_path(&snap.task_id);
        let eligible_for_journal_fallback = matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::ReadyForReview
        ) || snap.delivery_outcome == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
        let journal_stamp = eligible_for_journal_fallback
            .then(|| ha_store::file_stamp(&journal_path))
            .flatten();

        if let Some(hit) = self
            .projection_caches
            .deliverable_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&snap.task_id)
        {
            if hit.updated_at == snap.updated_at
                && hit.owner_epoch == snap.owner_epoch
                && hit.report_stamp == report_stamp
                && hit.journal_stamp == journal_stamp
            {
                return (hit.deliverable_content.clone(), hit.full_content_available);
            }
        }

        let deliverable_content = real_report_file
            .as_deref()
            .and_then(ha_store::read_trimmed_text_file)
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .and_then(|c| c.compressed.as_ref())
                    .and_then(|cm| cm.result.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                let out = snap.output.trim();
                (!out.is_empty()).then(|| out.to_string())
            })
            .or_else(|| {
                if !eligible_for_journal_fallback {
                    return None;
                }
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
            });

        let full_content_available = real_report_exists || deliverable_content.is_some();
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
            DeliverableMemoEntry {
                updated_at: snap.updated_at.clone(),
                owner_epoch: snap.owner_epoch,
                journal_stamp,
                report_stamp,
                deliverable_content: deliverable_content.clone(),
                full_content_available,
            },
        );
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
        use ha_operators::project_center_op::{
            evaluate_project_center_board_column, task_awaits_review, ProjectCenterBoardColumn,
            ProjectCenterBoardColumnFacts,
        };
        use ha_operators::subjects::s11_projection::{
            resolve_section_routing, resolve_workspace_project_center_scope, s11_execution_graph,
            s11_member_dual_status, s11_project_overview, ProjectCenterReadContext,
            ProjectCenterScopeParams, ProjectCenterTaskEntry, ProjectExecutionGraphRequest,
            ProjectMemberStatusRequest, ProjectOverviewRequest,
        };
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let trimmed_pid = project_id.trim();
        let pid = if trimmed_pid.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            trimmed_pid
        };
        let routing = resolve_section_routing(opts.section).expect("BOARD_SECTION_ROUTING_TABLE");
        let section_key = routing.section.as_str();
        let need_overview = routing.need_overview;
        let need_board = routing.need_board;
        let need_members = routing.need_members;
        let need_graph = routing.need_graph;
        let scope_params = ProjectCenterScopeParams::from_options(pid, String::new(), &opts, boot_check);
        let root_filter = scope_params.root_filter.as_deref();
        let tasks_version = self.tasks_version();
        let unfinished = |stage: Option<TaskStage>, status: TaskStatus| {
            stage != Some(TaskStage::Closed) && !status.is_terminal()
        };
        let is_global_ceo_scope = ha_types::is_global_project(pid) && !boot_check;

        // Phase 1: Single-lock zero-clone fingerprint & idle `boot_check` short-circuit.
        let (ws_scope, active_set, mut project_hasher, board_hint_root_id, matched_task_ids) = {
            let st = self.read_state();
            let ws_scope = resolve_workspace_project_center_scope(&st.workspaces, pid);
            let mut h = DefaultHasher::new();
            pid.hash(&mut h);
            is_global_ceo_scope.hash(&mut h);
            ws_scope.total_managed_projects.hash(&mut h);
            section_key.hash(&mut h);
            root_filter.hash(&mut h);
            opts.history_limit.hash(&mut h);
            opts.history_offset.hash(&mut h);
            opts.done_limit.hash(&mut h);
            opts.done_offset.hash(&mut h);
            opts.deliverables_limit.hash(&mut h);
            for a in &ws_scope.registered_agents {
                a.key.hash(&mut h);
                a.live.hash(&mut h);
            }

            let prefix = format!("{pid}:");
            let cwd_opt = (!ws_scope.project_cwd.trim().is_empty()).then_some(ws_scope.project_cwd.as_str());
            let matching = st.tasks.values().filter(|snap| {
                let scope_match = is_global_ceo_scope
                    || Self::task_matches_project_in_state(snap, Some(pid), Some(prefix.as_str()), cwd_opt);
                scope_match
                    && !snap.archived
                    && !snap.is_design_member()
                    && !snap.is_memory_background()
                    && !snap.is_system_wakeup_or_diagnostic()
            });

            if boot_check {
                let matched_snaps: Vec<&TaskSnapshot> = matching.collect();
                if !matched_snaps
                    .iter()
                    .any(|s| unfinished(s.stage, Self::effective_task_status_in_state(&st, s)))
                {
                    return Value::Null;
                }
                let ids: Vec<String> = matched_snaps.into_iter().map(|s| s.task_id.clone()).collect();
                (ws_scope, st.active.clone(), h, None, ids)
            } else {
                let mut matched_snaps: Vec<&TaskSnapshot> = matching.collect();
                matched_snaps.sort_by(|a, b| a.task_id.cmp(&b.task_id));
                let matched_ids_set: HashSet<&str> = matched_snaps.iter().map(|s| s.task_id.as_str()).collect();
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
                    snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()).hash(&mut h);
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
                            .map(|p| !matched_ids_set.contains(p))
                            .unwrap_or(true);
                        if is_root {
                            let active = unfinished(snap.stage, snap.status);
                            if board_hint.is_none_or(|(prev, prev_act)| {
                                (active, snap.updated_at.as_str()) > (prev_act, prev.updated_at.as_str())
                            }) {
                                board_hint = Some((*snap, active));
                            }
                        }
                    }
                }
                let hint_root_id = root_filter
                    .map(ToString::to_string)
                    .or_else(|| board_hint.map(|(s, _)| s.task_id.clone()));
                let ids: Vec<String> = matched_snaps.into_iter().map(|s| s.task_id.clone()).collect();
                (ws_scope, st.active.clone(), h, hint_root_id, ids)
            }
        };

        let cluster_state = (!boot_check).then(|| {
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
            cs
        });

        let patrol_cards = if need_overview && !boot_check {
            let cards = self.project_patrol_jobs_for_overview((!is_global_ceo_scope).then_some(pid));
            for card in &cards {
                for key in ["id", "updatedAt", "lastStatus", "lastRunAt", "nextRunAt", "lastChangedAt", "lastDelta"] {
                    card.get(key).and_then(Value::as_str).hash(&mut project_hasher);
                }
                for key in ["enabled", "isLiveRunning"] {
                    card.get(key).and_then(Value::as_bool).hash(&mut project_hasher);
                }
                for key in ["deltaLog", "actionItems"] {
                    card.get(key).and_then(Value::as_array).map(Vec::len).hash(&mut project_hasher);
                }
            }
            cards
        } else {
            Vec::new()
        };

        let design_sessions = if need_overview && !boot_check {
            let sessions = self.list_design_sessions((!is_global_ceo_scope).then_some(pid));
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
                ha_store::file_stamp(&self.swarm_board_path(rid))
                    .unwrap_or((0, 0))
                    .hash(&mut project_hasher);
            }
        }

        let swarm_concurrency_val = self.project_swarm_concurrency_json(Some(pid));
        swarm_concurrency_val.get("highConcurrency").and_then(Value::as_bool).hash(&mut project_hasher);
        swarm_concurrency_val.get("maxConcurrency").and_then(Value::as_u64).hash(&mut project_hasher);
        swarm_concurrency_val.get("globalMaxConcurrency").and_then(Value::as_u64).hash(&mut project_hasher);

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
                "projectName": ws_scope.project_name,
                "rootTaskId": root_filter,
                "section": section_key,
                "tasksVersion": tasks_version,
                "projectVersion": project_version,
            });
        }

        // Phase 2: Single-pass batch task projection (eliminating redundant S11BoardProjection double-pass).
        let agent_live_map: HashMap<String, bool> = ws_scope
            .registered_agents
            .iter()
            .map(|a| (a.key.clone(), a.live))
            .collect();

        let mut raw_snaps: Vec<TaskSnapshot> = {
            let st = self.read_state();
            matched_task_ids
                .iter()
                .filter_map(|id| st.tasks.get(id).cloned())
                .collect()
        };
        raw_snaps.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        let projected_tasks: Vec<ProjectedTask> = self.project_tasks_batch(raw_snaps);
        let live_reviewer_parents: HashSet<String> = projected_tasks
            .iter()
            .filter(|pt| {
                pt.snapshot.subagent_role == Some(ha_types::SubagentRole::Reviewer)
                    && matches!(
                        pt.snapshot.status,
                        TaskStatus::Created
                            | TaskStatus::Queued
                            | TaskStatus::Running
                            | TaskStatus::Waiting
                            | TaskStatus::Blocked
                    )
            })
            .filter_map(|pt| pt.snapshot.parent_task_id.clone())
            .collect();

        let entries: Vec<ProjectCenterTaskEntry> = {
            let st = self.read_state();
            projected_tasks
                .into_iter()
                .map(|pt| {
                    let has_live_rev = live_reviewer_parents.contains(&pt.snapshot.task_id);
                    let awaits_review = task_awaits_review(&pt.snapshot, has_live_rev);
                    let center_column = evaluate_project_center_board_column(
                        ProjectCenterBoardColumnFacts {
                            is_closed: pt.snapshot.stage == Some(TaskStage::Closed),
                            status: pt.snapshot.status,
                            awaits_review,
                        },
                    )
                    .unwrap_or(ProjectCenterBoardColumn::Pending);
                    let (inference_paused, approver_live, approver_paused) = if boot_check {
                        let paused = Self::is_task_inference_paused_in_state(&st, &pt.snapshot);
                        let (ap_live, ap_paused) = pt
                            .snapshot
                            .pending_approval
                            .as_ref()
                            .map(|ap| {
                                let key = ap.current_approver.as_str();
                                let live = ws_scope
                                    .global_agent_live_map
                                    .get(key)
                                    .copied()
                                    .or_else(|| agent_live_map.get(key).copied());
                                (live, st.inference_pause.paused_agents.contains_key(key))
                            })
                            .unwrap_or((None, false));
                        (paused, ap_live, ap_paused)
                    } else {
                        (false, None, false)
                    };
                    ProjectCenterTaskEntry {
                        snapshot: pt.snapshot,
                        runtime_status: pt.runtime_status,
                        semantic_stage: pt.semantic_stage,
                        waiting_on_timer: pt.waiting_on_timer,
                        waiting_on_managed_exec: pt.waiting_on_managed_exec,
                        running_managed_exec_count: pt.running_managed_exec_count,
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

        let req_goal_probe = (need_overview && !boot_check)
            .then(|| probe_project_requirements_goal(Some(&ws_scope.project_cwd)))
            .flatten();

        let (local_node_id, cluster_nodes) = if let Some(cs) = cluster_state {
            let mut nodes = Vec::with_capacity(1 + cs.peers.len());
            nodes.push(json!({
                "nodeId": cs.local_node_id,
                "role": cs.role,
                "online": true,
                "liveTasks": active_set.len(),
                "projectCount": ws_scope.total_managed_projects,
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

        let mut params = scope_params;
        params.project_name = ws_scope.project_name.clone();
        let root_task_id_out = params.root_filter.clone();
        let mut read_ctx = ProjectCenterReadContext::new(
            params,
            active_set,
            agent_live_map,
            entries,
            design_sessions,
            req_goal_probe,
        )
        .with_scope_metadata(
            local_node_id,
            ws_scope.project_names_by_id,
            cluster_nodes,
            ws_scope.total_managed_projects,
        );

        if boot_check {
            return s11_execution_graph()
                .run(
                    &read_ctx,
                    ProjectExecutionGraphRequest {
                        include_full_graph: false,
                        boot_check: true,
                    },
                )
                .expect("S11ExecutionGraph boot_check")
                .boot_graph
                .unwrap_or(Value::Null);
        }

        if need_overview || need_board {
            for (tid, report_path) in read_ctx.visible_deliverable_targets(need_overview, need_board) {
                if let Some(snap) = read_ctx.snaps_by_id.get(&tid) {
                    let task_cwd = snap
                        .workspace_cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&ws_scope.project_cwd);
                    let resolved = self.resolve_deliverable_content_and_availability(
                        snap,
                        report_path.as_deref(),
                        task_cwd,
                    );
                    read_ctx.deliverables_by_task_id.insert(tid, resolved);
                }
            }
        }

        let (overview_val, board_val, leaders) = if need_overview || need_board {
            let out = s11_project_overview()
                .run(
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

        let swarm_board_val = need_board.then(|| {
            let topo = read_ctx.indexed_topology();
            let swarm_board_root_id = root_task_id_out
                .clone()
                .or_else(|| topo.active_root_indices.first().map(|&i| read_ctx.tasks[i].snapshot.task_id.clone()))
                .or_else(|| topo.root_indices.first().map(|&i| read_ctx.tasks[i].snapshot.task_id.clone()));
            match swarm_board_root_id.as_deref() {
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
            }
        });

        let members_val = need_members.then(|| {
            s11_member_dual_status()
                .run(&read_ctx, ProjectMemberStatusRequest::default())
                .expect("S11MemberDualStatus")
                .members
        });

        let graph_val = if need_graph {
            s11_execution_graph()
                .run(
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
        resp.insert("projectName".into(), json!(ws_scope.project_name));
        resp.insert("rootTaskId".into(), json!(root_task_id_out));
        resp.insert("section".into(), json!(section_key));
        resp.insert("tasksVersion".into(), json!(tasks_version));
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

    /// Dispatches or reuses a dedicated read-only Auditor task (`S4_DEAD_UPSTREAM_AUDIT_DISPATCH`)
    /// inspecting dead-upstream blocked nodes in `project_id`.
    pub fn dispatch_dead_upstream_audit(
        self: &Arc<Self>,
        project_id: &str,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, ha_types::KernelError> {
        use ha_operators::subjects::s11_projection::build_dead_upstream_dispatch_response;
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
                    .ok_or_else(|| ha_types::KernelError::UnknownTask(plan.existing_task_id.clone()))?;
                Ok(build_dead_upstream_dispatch_response(
                    true,
                    &pid,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    &plan.projection,
                    json!(existing_proj),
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
                let projection = {
                    let st = self.read_state();
                    let cleanup_snap = ha_operators::project_center_op::find_cleanup_task_for_dead_audit(
                        &st.tasks,
                        &created.snapshot.task_id,
                    );
                    ha_operators::project_center_op::project_dead_upstream_audit_entry(
                        &created.snapshot,
                        cleanup_snap,
                        &st.active,
                        &plan.audited_task_ids,
                    )
                    .map_err(ha_types::KernelError::Invalid)?
                };
                Ok(build_dead_upstream_dispatch_response(
                    false,
                    &plan.project_id,
                    &plan.audited_task_ids,
                    &plan.dead_upstream_ids,
                    &projection,
                    json!(created),
                ))
            }
        }
    }
}
