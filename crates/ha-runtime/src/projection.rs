use super::*;
use ha_operators::subjects::s11_runtime_projection_plan::{
    advance_task_real_progress_stats, build_chat_message_record,
    fold_effective_chat_entries as fold_effective_chat_entries_pure,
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

#[path = "project_center.rs"]
mod project_center;
pub use ha_types::{
    AgentNode, CallChainStallDiagnosis, FoldedChatSnapshot, ProjectNode, TaskConclusionMeta,
    TaskLiveStats, WorkspaceNode, WorkspaceRegistry,
};
pub use project_center::ProjectCenterOptions;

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
}

fn collect_descendants_bfs<'a>(
    root_id: &str,
    children_by_parent: &HashMap<&str, Vec<&'a TaskSnapshot>>,
) -> Vec<&'a TaskSnapshot> {
    let mut descendants = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(root_id);
    queue.push_back(root_id);
    while let Some(cur) = queue.pop_front() {
        if let Some(children) = children_by_parent.get(cur) {
            for child in children {
                if seen.insert(child.task_id.as_str()) {
                    descendants.push(*child);
                    queue.push_back(child.task_id.as_str());
                }
            }
        }
    }
    descendants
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
    descendants: &[&TaskSnapshot],
    children_by_parent: &HashMap<&str, Vec<&TaskSnapshot>>,
) -> &'static str {
    match snap.subagent_role {
        Some(ha_types::SubagentRole::Auditor) => return "auditing",
        Some(ha_types::SubagentRole::Reviewer) => return "reviewing",
        _ => {}
    }

    let mut has_live_auditor = false;
    let mut has_live_reviewer = false;
    for d in descendants {
        let eff_d = KernelRuntime::effective_task_status_in_state(st, d);
        if !ha_operators::status_projection_op::is_live_task_status(eff_d) {
            continue;
        }
        match d.subagent_role {
            Some(ha_types::SubagentRole::Auditor) => has_live_auditor = true,
            Some(ha_types::SubagentRole::Reviewer) => has_live_reviewer = true,
            _ => {}
        }
    }
    if has_live_auditor {
        return "auditing";
    }
    if has_live_reviewer {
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
    let descendant_rejected = descendants
        .iter()
        .any(|d| is_rejected_reviewer_task_in_state(st, d));

    if has_rejected_review_receipt(snap)
        || parent_rejected
        || prior_sibling_rejected
        || descendant_rejected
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

    #[cfg(test)]
    pub(crate) fn is_task_running_or_queued_in_state(
        st: &crate::RuntimeState,
        t: &TaskSnapshot,
    ) -> bool {
        !t.archived
            && t.stage != Some(TaskStage::Closed)
            && ha_operators::status_projection_op::is_live_task_status(
                Self::effective_task_status_in_state(st, t),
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

    /// Single-pass $O(N)$ batch task projection: acquires `task_live_stats` + `state` read locks
    /// and loads `TicketLedgerIndex` ONCE across the entire batch, delegating per-task live-stats,
    /// callchain stall diagnosis, owner normalization, and semantic stage to `S11CallChainStallAndLiveStatsPlan`.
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

        snaps
            .into_iter()
            .map(|mut effective| {
                let eff = Self::effective_task_status_in_state(&st, &effective);
                effective.status = eff;
                let is_active = eff == TaskStatus::Running;
                let is_queued = eff == TaskStatus::Queued;
                let waiting_on_timer =
                    !is_active && timer_task_ids.contains(effective.task_id.as_str());
                let audit_advice = st.approval_audits.get(&effective.task_id).cloned();
                normalize_non_waiting_task_owner(&mut effective);
                let is_hold_state = matches!(
                    effective.status,
                    TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
                );
                let runtime_status =
                    ha_operators::subjects::s11_projection::project_task_runtime_status(
                        is_active,
                        waiting_on_timer,
                        is_queued,
                        is_hold_state,
                    )
                    .expect("TASK_RUNTIME_STATUS_PROJECTION_TABLE covers all combinations");
                let ctx = CallChainStallPlanContext {
                    tasks: &st.tasks,
                    active: &st.active,
                    queue: &st.queue,
                    stats_map: &stats_map,
                    timer_task_ids: &timer_task_ids,
                    children_by_parent: &children_by_parent,
                    snap: &effective,
                    subagent_defaults: &st.subagent_defaults,
                    provider_pool: &st.provider_pool,
                    default_provider_id: st.default_provider_id.as_deref(),
                    default_model_id: st.default_model_id.as_deref(),
                    fallback_endpoint_model: &self.config.default_endpoint.model,
                };
                let stall_out = s11_callchain_stall_and_live_stats_plan()
                    .run(
                        &ctx,
                        CallChainStallPlanRequest {
                            waiting_on_timer,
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
                        Self::evaluate_snapshot_delivery_indexed(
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
                        is_paused,
                        caller_role: None,
                        approval_channel: None,
                        engineering_delivery_blocked_reason,
                    },
                );
                let descendants =
                    collect_descendants_bfs(&effective.task_id, &children_by_parent);
                let tree_descendant_count = descendants.len();
                let tree_live_descendant_count = descendants
                    .iter()
                    .filter(|d| {
                        let d_eff = Self::effective_task_status_in_state(&st, d);
                        ha_operators::status_projection_op::is_live_task_status(d_eff)
                    })
                    .count();
                let waiting_descendants: Vec<&TaskSnapshot> = descendants
                    .iter()
                    .copied()
                    .filter(|d| is_human_approval_required_in_state(&st, d))
                    .collect();
                let tree_effective_status = if ha_operators::status_projection_op::is_live_task_status(
                    effective.status,
                ) || tree_live_descendant_count > 0
                {
                    TaskStatus::Running
                } else if is_human_approval_required_in_state(&st, &effective)
                    || !waiting_descendants.is_empty()
                {
                    if effective.status == TaskStatus::Blocked
                        || waiting_descendants.iter().any(|d| {
                            Self::effective_task_status_in_state(&st, d) == TaskStatus::Blocked
                        })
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
                    &descendants,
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
                ProjectedTask {
                    snapshot: effective,
                    runtime_status,
                    semantic_stage,
                    waiting_on_timer,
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
                }
            })
            .collect()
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
        let timer_task_ids: HashSet<&str> = st
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.as_deref())
            .collect();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for child in st.tasks.values() {
            if let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(child);
            }
        }
        let ctx = CallChainStallPlanContext {
            tasks: &st.tasks,
            active: &st.active,
            queue: &st.queue,
            stats_map: &stats_map,
            timer_task_ids: &timer_task_ids,
            children_by_parent: &children_by_parent,
            snap,
            subagent_defaults: &st.subagent_defaults,
            provider_pool: &st.provider_pool,
            default_provider_id: st.default_provider_id.as_deref(),
            default_model_id: st.default_model_id.as_deref(),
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
        let (ctx, req) = crate::subjects::s11_projection::build_board_projection_inputs(
            self,
            ha_types::BoardProjectionMode::ScopeStatus,
            effective_caller,
            project_id,
            None,
            false,
            false,
        );
        let admitted = crate::subjects::s11_projection::admit_board_projection(&ctx, req)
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
        let (ctx, req) = crate::subjects::s11_projection::build_board_projection_inputs(
            self,
            ha_types::BoardProjectionMode::UnifiedStateSnapshot,
            effective_caller,
            project_id,
            None,
            include_tickets,
            false,
        );
        let admitted = crate::subjects::s11_projection::admit_board_projection(&ctx, req)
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
        let error_slots = self.list_session_error_slot(caller_agent_key);
        let agent_tasks = self.list_tasks_for_agent(Some(caller_agent_key));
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
            if guard.len() >= DEFAULT_CHAT_FOLD_AND_ROLLBACK_POLICY_TABLE.chat_cache_capacity
                && !guard.contains_key(&path)
            {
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

    pub fn latest_chat_rollback_seq(&self, agent_key: Option<&str>) -> u64 {
        self.load_folded_chat_snapshot(agent_key).latest_rollback_seq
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

    pub fn chat_has_rollback_after(&self, agent_key: Option<&str>, since_seq: u64) -> bool {
        self.latest_chat_rollback_seq(agent_key) > since_seq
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

    pub async fn rollback_session_before_seq(
        self: &Arc<Self>,
        agent_key: &str,
        seq: u64,
    ) -> Result<Value, ha_types::KernelError> {
        if seq == 0 {
            return Err(ha_types::KernelError::Invalid("seq 必须大于 0".into()));
        }
        let chat_path = self.chat_path(Some(agent_key));
        let entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));
        let target_entry = entries
            .iter()
            .find(|e| e.seq == seq)
            .cloned()
            .ok_or_else(|| ha_types::KernelError::Invalid(format!("未找到消息 #{seq}")))?;
        self.commit_rollback_session_before_seq(agent_key, seq, &target_entry)
            .await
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

        let _ = self
            .stop_agent_cascade(agent_key, "session-rerun-rollback")
            .await;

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
                let _ = self
                    .stop_task_set_internal(&need_stop, "session-rerun-rollback", true, true)
                    .await;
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

        let rollback = match self
            .commit_rollback_session_before_seq(agent_key, seq, &pre_plan.target_entry)
            .await
        {
            Ok(rb) => rb,
            Err(err) => {
                if let Some(guard) = prepared.guard {
                    guard.fail(&err.to_string());
                }
                return Err(err);
            }
        };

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
        crate::subjects::s11_projection::project_authoritative_status(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn task_snapshot(value: serde_json::Value) -> TaskSnapshot {
        serde_json::from_value(value).expect("valid task snapshot fixture")
    }

    #[tokio::test]
    async fn waiting_parent_projects_live_reviewer_as_review_wait() {
        let dir = std::env::temp_dir().join(format!("ha-proj-wait-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let parent = task_snapshot(serde_json::json!({
            "taskId": "parent",
            "title": "delivery",
            "directive": "review delivery",
            "ownerEpoch": 1,
            "status": "waiting",
            "createdAt": "2026-12-12T00:00:00Z",
            "updatedAt": "2026-12-12T00:00:00Z"
        }));
        let reviewer = task_snapshot(serde_json::json!({
            "taskId": "reviewer",
            "title": "review",
            "directive": "review delivery",
            "parentTaskId": "parent",
            "ownerEpoch": 1,
            "subagentRole": "reviewer",
            "status": "running",
            "createdAt": "2026-12-12T00:00:00Z",
            "updatedAt": "2026-12-12T00:00:00Z"
        }));
        {
            let mut state = rt.state.write().unwrap_or_else(|e| e.into_inner());
            state.tasks.insert(parent.task_id.clone(), parent.clone());
            state.tasks.insert(reviewer.task_id.clone(), reviewer);
            state.active.insert("reviewer".to_string());
        }

        let projected = rt.project_task_owned(parent);
        assert_eq!(projected.semantic_stage, "等待审查");
        assert!(projected.snapshot.pending_approval.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn append_chat_skips_zero_width_only_assistant_replies() {
        let dir = std::env::temp_dir().join(format!("ha-proj-zw-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        rt.append_chat("assistant", "\u{200B}\u{200C}\u{FEFF} ", Some("p1:explicit"), Some("t1"), &[]);
        assert!(rt.read_chat_history(Some("p1:explicit")).is_empty());

        rt.append_chat("assistant", "\u{200B}实际回复内容\u{200B}", Some("p1:explicit"), Some("t1"), &[]);
        let history = rt.read_chat_history(Some("p1:explicit"));
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].data.get("content").and_then(|v| v.as_str()),
            Some("实际回复内容")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn append_task_conclusion_emits_distinct_epochs_and_checkpoints_without_user_turn() {
        let dir = std::env::temp_dir().join(format!("ha-proj-concl-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let agent = "p1:explicit";
        let meta_e1 = TaskConclusionMeta {
            task_title: "Main session".into(),
            task_outcome: "succeeded".into(),
            checkpoint_id: Some("ckpt-1".into()),
            owner_epoch: Some(12),
            ..Default::default()
        };
        rt.append_task_conclusion_chat_with_meta("第 1 次汇报", agent, "task-main", Some(&meta_e1));
        // Duplicate same epoch/checkpoint is dropped.
        rt.append_task_conclusion_chat_with_meta("第 1 次汇报（同 epoch 重复）", agent, "task-main", Some(&meta_e1));
        // Reopened by lead handoff without a new user message: new epoch & checkpoint MUST emit.
        let meta_e2 = TaskConclusionMeta {
            task_title: "Main session".into(),
            task_outcome: "succeeded".into(),
            checkpoint_id: Some("ckpt-2".into()),
            owner_epoch: Some(14),
            ..Default::default()
        };
        rt.append_task_conclusion_chat_with_meta("第 2 次唤醒后等待用户拍板", agent, "task-main", Some(&meta_e2));
        // Identical text body across epochs is still deduplicated.
        let meta_e3 = TaskConclusionMeta {
            task_title: "Main session".into(),
            task_outcome: "succeeded".into(),
            checkpoint_id: Some("ckpt-3".into()),
            owner_epoch: Some(15),
            ..Default::default()
        };
        rt.append_task_conclusion_chat_with_meta("第 2 次唤醒后等待用户拍板", agent, "task-main", Some(&meta_e3));

        let history = rt.read_chat_history(Some(agent));
        assert_eq!(history.len(), 2, "expected distinct replies from epoch 12 and epoch 14");
        assert_eq!(
            history[1].data.get("conclusionOwnerEpoch").and_then(Value::as_u64),
            Some(14)
        );
        assert_eq!(
            history[1].data.get("conclusionCheckpointId").and_then(Value::as_str),
            Some("ckpt-2")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rerun_session_from_seq_rolls_back_chat_main_journal_live_context_and_post_cutoff_tasks() {
        let dir = std::env::temp_dir().join(format!("ha-rerun-rb-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".to_string()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws_dir = dir.join("ws-p1");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = rt.create_workspace("Project 1", &ws_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let agent = format!("{proj_id}:explicit");
        let implicit_agent = format!("{proj_id}:implicit");

        // Invalid seq fails closed with zero side effects.
        assert!(rt.rollback_session_before_seq(&agent, 0).await.is_err());
        assert!(rt.rollback_session_before_seq(&agent, 99).await.is_err());

        // Turn 1: direct Q&A -> seq 1 (user), seq 2 (assistant)
        rt.receive_chat("first?", Some(&agent), None, Vec::new()).await.unwrap();
        // Shared main session task created BEFORE turn 2
        let main_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "main session".into(),
                    directive: "first main turn".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(agent.clone()),
                    agent_key: Some(agent.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let main_tid = main_task.snapshot.task_id.clone();
        rt.save_live_turn_context(
            &main_tid,
            crate::LiveTurnContext {
                inbox: Default::default(),
                holder: agent.clone(),
                role: ha_types::ConsoleAgentRole::Explicit,
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                messages: vec![ha_types::ModelMessage {
                    role: ha_types::MessageRole::User,
                    content: "stale live message".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                }],
                checkpoint_count: 0,
                seen_journal_len: 1,
            },
        );
        std::thread::sleep(std::time::Duration::from_millis(15));

        // Turn 2: seq 3 (user), seq 4 (assistant) + journal input + post-cutoff child task
        rt.receive_chat("second?", Some(&agent), None, Vec::new()).await.unwrap();
        let cutoff_seq = rt.read_chat_history(Some(&agent))[2].seq;
        let mut inp_data = std::collections::BTreeMap::new();
        inp_data.insert("text".into(), serde_json::json!("second?"));
        inp_data.insert("source".into(), serde_json::json!("chat_reuse"));
        inp_data.insert("isHumanOrigin".into(), serde_json::json!(true));
        rt.store.append(&rt.store.journal_path(&main_tid), "task.input", inp_data).unwrap();
        let post_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "post cutoff".into(),
                    directive: "created after seq 3".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(agent.clone()),
                    parent_task_id: Some(main_tid.clone()),
                    initial_owner: Some(implicit_agent.clone()),
                    agent_key: Some(implicit_agent.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        // Turn 3: seq 5 (user), seq 6 (assistant)
        rt.receive_chat("third?", Some(&agent), None, Vec::new()).await.unwrap();
        assert_eq!(rt.read_chat_history(Some(&agent)).len(), 6);

        // Rerun from turn 2 (`cutoff_seq = 3`) with edited prompt `"second-rerun?"`.
        let rerun_res = rt
            .rerun_session_from_seq(&agent, cutoff_seq, "second-rerun?", None, Vec::new())
            .await
            .unwrap();
        assert_eq!(rerun_res["rolledBackBeforeSeq"], cutoff_seq);

        let after_chat = rt.read_chat_history(Some(&agent));
        let contents: Vec<&str> = after_chat
            .iter()
            .filter_map(|e| e.data.get("content").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            contents,
            vec![
                "first?",
                "已直接回答：first?",
                "second-rerun?",
                "已直接回答：second-rerun?",
            ],
            "chat history must roll back turn 2 & turn 3 and keep turn 1 + rerun turn"
        );
        assert!(
            rt.take_live_turn_context(&main_tid).is_none(),
            "in-memory & disk live_turn_context must be cleared on rollback"
        );
        let main_journal = rt.store.replay(&rt.store.journal_path(&main_tid));
        assert!(
            !main_journal.iter().any(|e| e.kind == "task.input" && e.data.get("text").and_then(|v| v.as_str()) == Some("second?")),
            "post-cutoff task.input in shared main session journal must be rolled back"
        );
        assert!(
            rt.get_task(&post_task.snapshot.task_id).unwrap().snapshot.archived,
            "tasks created at/after cutoff must be archived"
        );
        let raw_chat = rt.store.replay(&rt.chat_path(Some(&agent)));
        assert!(
            raw_chat.iter().any(|e| e.kind == "chat.rollback"),
            "chat.jsonl must append chat.rollback non-destructively instead of rewriting"
        );
        assert!(raw_chat.len() >= 9, "original messages must remain in raw chat.jsonl");
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn spawn_mock_intake_server<F>(
        handler: F,
    ) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>>
            + Send
            + Sync
            + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let handler = std::sync::Arc::new(handler);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let handler = std::sync::Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
                                for line in String::from_utf8_lossy(&bytes[..pos]).lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                                header_end = Some(pos + 4);
                            }
                        }
                        if header_end.is_some_and(|end| bytes.len() >= end + content_len) {
                            break;
                        }
                    }
                    let req_str = String::from_utf8_lossy(&bytes).to_string();
                    let resp = handler(req_str).await;
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base_url, handle)
    }

    fn http_json_response(status_line: &str, body: Value) -> String {
        let s = body.to_string();
        format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            s.len(),
            s
        )
    }

    #[tokio::test]
    async fn rerun_session_rejects_invalid_non_user_and_empty_with_zero_writes() {
        let dir = std::env::temp_dir().join(format!("ha-rerun-precond-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".to_string()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws_dir = dir.join("ws-p1");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = rt.create_workspace("Project 1", &ws_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let agent = format!("{proj_id}:explicit");

        rt.receive_chat("first?", Some(&agent), None, Vec::new()).await.unwrap();
        let raw_before = std::fs::read_to_string(rt.chat_path(Some(&agent))).unwrap();

        let err_missing = rt
            .rerun_session_from_seq(&agent, 99_999, "edit", None, Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(err_missing, ha_types::KernelError::Invalid(_)));

        // seq=2 is assistant reply -> must be rejected with zero writes
        let err_non_user = rt
            .rerun_session_from_seq(&agent, 2, "edit assistant", None, Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(err_non_user, ha_types::KernelError::Invalid(_)));

        let err_empty = rt
            .rerun_session_from_seq(&agent, 1, "   ", None, Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(err_empty, ha_types::KernelError::Invalid(_)));

        let raw_after = std::fs::read_to_string(rt.chat_path(Some(&agent))).unwrap();
        assert_eq!(raw_before, raw_after, "failed preconditions must leave chat.jsonl untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rerun_session_failed_intake_preserves_original_messages_and_tasks() {
        let dir = std::env::temp_dir().join(format!("ha-rerun-fail-{}", uuid::Uuid::new_v4().simple()));
        let ws_dir = dir.join("ws-p1");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let (base_url, server) = spawn_mock_intake_server(|_req| {
            Box::pin(async move {
                http_json_response(
                    "400 Bad Request",
                    json!({ "error": { "message": "simulated intake rejection" } }),
                )
            })
        })
        .await;

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("rcc".to_string()),
            rcc_base_url: Some(base_url),
            model: Some("gpt-test".to_string()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("Project 1", &ws_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let agent = format!("{proj_id}:explicit");

        rt.append_chat("user", "turn 1 question", Some(&agent), None, &[]);
        rt.append_chat("assistant", "turn 1 answer", Some(&agent), None, &[]);
        std::thread::sleep(std::time::Duration::from_millis(10));
        rt.append_chat("user", "turn 2 question", Some(&agent), None, &[]);
        rt.append_chat("assistant", "turn 2 answer", Some(&agent), None, &[]);

        let post_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "post-cutoff".into(),
                    directive: "do work".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(agent.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let raw_before = std::fs::read_to_string(rt.chat_path(Some(&agent))).unwrap();

        let err = rt
            .rerun_session_from_seq(&agent, 1, "rerun turn 1", None, Vec::new())
            .await
            .unwrap_err();
        server.abort();
        assert!(matches!(err, ha_types::KernelError::Invalid(_)));

        let raw_after = std::fs::read_to_string(rt.chat_path(Some(&agent))).unwrap();
        assert_eq!(raw_before, raw_after, "failed Intake must NOT mutate chat.jsonl");
        assert_eq!(rt.read_chat_history(Some(&agent)).len(), 4);
        assert!(
            !rt.get_task(&post_task.snapshot.task_id).unwrap().snapshot.archived,
            "failed Intake must NOT archive tasks"
        );
        assert!(rt.active_intakes_list().is_empty(), "active_intakes must be cleaned up on Err");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rerun_session_cutoff_context_non_destructive_rollback_and_inheritance() {
        let dir = std::env::temp_dir().join(format!("ha-rerun-inherit-{}", uuid::Uuid::new_v4().simple()));
        let ws_dir = dir.join("ws-p1");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let captured_requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let (base_url, server) = spawn_mock_intake_server({
            let captured_requests = std::sync::Arc::clone(&captured_requests);
            move |req| {
                let captured_requests = std::sync::Arc::clone(&captured_requests);
                Box::pin(async move {
                    captured_requests.lock().unwrap().push(req);
                    let decision = "{\"kind\":\"answer\",\"answer\":\"rerun ok\",\"sessionTitle\":\"重跑会话\"}";
                    http_json_response(
                        "200 OK",
                        json!({
                            "id": "resp_rerun",
                            "object": "response",
                            "status": "completed",
                            "output": [{
                                "type": "message",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": decision }]
                            }],
                            "output_text": decision,
                            "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 }
                        }),
                    )
                })
            }
        })
        .await;

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("rcc".to_string()),
            rcc_base_url: Some(base_url),
            model: Some("gpt-test".to_string()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("Project 1", &ws_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let agent = format!("{proj_id}:explicit");

        let pre_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "PRE_CUTOFF_TASK".into(),
                    directive: "before cutoff".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(agent.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let _ = pre_task;
        rt.append_chat("user", "PRE_CUTOFF_CHAT_1", Some(&agent), None, &[]);
        rt.append_chat("assistant", "PRE_CUTOFF_ANS_1", Some(&agent), None, &[]);
        std::thread::sleep(std::time::Duration::from_millis(15));

        let img = ha_types::ImageAttachment {
            id: Some("img-1".into()),
            name: Some("diagram.png".into()),
            mime_type: "image/png".into(),
            data_url: "data:image/png;base64,AAAA".into(),
            size_bytes: Some(4),
        };
        rt.append_chat_with_delivery_id_and_provider(
            "user",
            "TARGET_USER_MSG_2",
            Some(&agent),
            None,
            std::slice::from_ref(&img),
            None,
            Some("provider-inherited-1"),
        )
        .unwrap();
        let target_entry = rt.read_chat_history(Some(&agent)).pop().unwrap();
        rt.append_chat("assistant", "POST_CUTOFF_ANS_2", Some(&agent), None, &[]);
        std::thread::sleep(std::time::Duration::from_millis(15));
        let post_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "POST_CUTOFF_TASK".into(),
                    directive: "after cutoff".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(agent.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let cutoff_ctx = rt.build_intake_context_reference_with_cutoff(
            &agent,
            Some((target_entry.seq, target_entry.ts.as_str())),
        );
        assert!(cutoff_ctx.contains("PRE_CUTOFF_CHAT_1"));
        assert!(cutoff_ctx.contains("PRE_CUTOFF_TASK"));
        assert!(!cutoff_ctx.contains("TARGET_USER_MSG_2"));
        assert!(!cutoff_ctx.contains("POST_CUTOFF_ANS_2"));
        assert!(!cutoff_ctx.contains("POST_CUTOFF_TASK"));

        let res = rt
            .rerun_session_from_seq(&agent, target_entry.seq, "RERUN_EDITED_2?", None, Vec::new())
            .await
            .unwrap();
        server.abort();
        assert_eq!(res["rolledBackBeforeSeq"], target_entry.seq);
        assert!(res["requestId"].as_str().is_some_and(|s| !s.is_empty()));

        let req_body = captured_requests.lock().unwrap().join("\n");
        assert!(req_body.contains("PRE_CUTOFF_CHAT_1"));
        assert!(!req_body.contains("POST_CUTOFF_ANS_2"));
        assert!(!req_body.contains("POST_CUTOFF_TASK"));

        let folded = rt.read_chat_history(Some(&agent));
        let contents: Vec<&str> = folded
            .iter()
            .filter_map(|e| e.data.get("content").and_then(Value::as_str))
            .collect();
        assert_eq!(
            contents,
            vec!["PRE_CUTOFF_CHAT_1", "PRE_CUTOFF_ANS_1", "RERUN_EDITED_2?", "rerun ok"]
        );
        let rerun_user = &folded[2];
        assert_eq!(
            rerun_user.data.get("providerId").and_then(Value::as_str),
            Some("provider-inherited-1"),
            "rerun must inherit providerId from target entry"
        );
        let inherited_imgs: Vec<ha_types::ImageAttachment> = serde_json::from_value(
            rerun_user.data.get("images").cloned().unwrap(),
        )
        .unwrap();
        assert_eq!(inherited_imgs, vec![img], "rerun must inherit images from target entry");

        let rb_seq = rt.latest_chat_rollback_seq(Some(&agent));
        assert!(rb_seq > target_entry.seq);
        assert!(rt.chat_has_rollback_after(Some(&agent), target_entry.seq));
        assert!(!rt.chat_has_rollback_after(Some(&agent), rb_seq));
        assert!(rt.get_task(&post_task.snapshot.task_id).unwrap().snapshot.archived);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn active_intakes_marks_agent_busy_and_clears_on_ok_and_err() {
        let dir = std::env::temp_dir().join(format!("ha-active-intake-{}", uuid::Uuid::new_v4().simple()));
        let ws_dir = dir.join("ws-p1");
        std::fs::create_dir_all(&ws_dir).unwrap();

        let started = std::sync::Arc::new(tokio::sync::Notify::new());
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        let fail_next = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (base_url, server) = spawn_mock_intake_server({
            let started = std::sync::Arc::clone(&started);
            let gate = std::sync::Arc::clone(&gate);
            let fail_next = std::sync::Arc::clone(&fail_next);
            move |_req| {
                let started = std::sync::Arc::clone(&started);
                let gate = std::sync::Arc::clone(&gate);
                let fail_next = std::sync::Arc::clone(&fail_next);
                Box::pin(async move {
                    if fail_next.load(std::sync::atomic::Ordering::SeqCst) {
                        return http_json_response(
                            "400 Bad Request",
                            json!({ "error": { "message": "boom" } }),
                        );
                    }
                    started.notify_one();
                    gate.notified().await;
                    let decision = "{\"kind\":\"answer\",\"answer\":\"simple ok\",\"sessionTitle\":\"问答\"}";
                    http_json_response(
                        "200 OK",
                        json!({
                            "id": "resp_intake",
                            "object": "response",
                            "status": "completed",
                            "output": [{
                                "type": "message",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": decision }]
                            }],
                            "output_text": decision,
                            "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 }
                        }),
                    )
                })
            }
        })
        .await;

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("rcc".to_string()),
            rcc_base_url: Some(base_url),
            model: Some("gpt-test".to_string()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("Project 1", &ws_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let agent = format!("{proj_id}:explicit");

        let rt_bg = Arc::clone(&rt);
        let agent_bg = agent.clone();
        let handle = tokio::spawn(async move {
            rt_bg
                .receive_chat_with_provider_and_delivery_id(
                    "simple question?",
                    Some(&agent_bg),
                    None,
                    Vec::new(),
                    None,
                    None,
                    Some("req-dedup-1"),
                )
                .await
        });

        started.notified().await;
        let active = rt.active_intakes_list();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].request_id, "req-dedup-1");
        assert_eq!(active[0].stage, "routing");

        let proj = rt.authoritative_status_projection();
        assert_eq!(proj.agents[&agent].runtime_status, "busy");
        assert_eq!(proj.agents[&agent].live_count, 1);
        assert_eq!(proj.agents[&agent].reasoning_count, 1);
        let targets = &proj.projects[&proj_id].reasoning_tasks;
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].agent_key, agent);
        assert!(targets[0].task_id.is_none());
        assert!(proj.projects[&proj_id].is_busy);
        assert_eq!(proj.projects[&proj_id].live_count, 1);
        assert_eq!(proj.global.live_count, 1);
        assert_eq!(proj.global.active_project_count, 1);

        gate.notify_one();
        let ok_res = handle.await.unwrap().unwrap();
        assert_eq!(ok_res["requestId"], "req-dedup-1");
        assert!(rt.active_intakes_list().is_empty());
        assert!(
            rt.list_tasks(Some(&proj_id)).is_empty(),
            "simple Answer must NOT create an engineering Task"
        );
        let proj_after = rt.authoritative_status_projection();
        assert_eq!(proj_after.agents[&agent].runtime_status, "idle");
        assert_eq!(proj_after.global.live_count, 0);

        // Idempotent dedup via deliveryEventId/requestId
        let dedup_res = rt
            .receive_chat_with_provider_and_delivery_id(
                "simple question?",
                Some(&agent),
                None,
                Vec::new(),
                None,
                None,
                Some("req-dedup-1"),
            )
            .await
            .unwrap();
        assert_eq!(dedup_res, ok_res);

        // Failure path clears active_intakes and creates zero tasks
        fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
        let err = rt
            .receive_chat_with_provider_and_delivery_id(
                "fail me",
                Some(&agent),
                None,
                Vec::new(),
                None,
                None,
                Some("req-fail-1"),
            )
            .await
            .unwrap_err();
        server.abort();
        assert!(matches!(err, ha_types::KernelError::Invalid(_)));
        assert!(rt.active_intakes_list().is_empty());
        assert!(rt.list_tasks(Some(&proj_id)).is_empty());

        let intake_log = rt.store.replay(&rt.intake_log_path());
        assert!(intake_log.iter().any(|e| e.kind == "intake.accepted"));
        assert!(intake_log.iter().any(|e| e.kind == "intake.completed"));
        assert!(intake_log.iter().any(|e| e.kind == "intake.failed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn project_tasks_batch_emits_tree_status_phase_scope_and_target_path() {
        let dir = std::env::temp_dir().join(format!(
            "ha-proj-fields-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let parent = task_snapshot(serde_json::json!({
            "taskId": "p-done",
            "title": "parent delivery",
            "directive": "deliver",
            "ownerEpoch": 1,
            "status": "succeeded",
            "createdAt": "2026-12-12T00:00:00Z",
            "updatedAt": "2026-12-12T00:00:00Z"
        }));
        let live_reviewer = task_snapshot(serde_json::json!({
            "taskId": "c-rev",
            "title": "review child",
            "directive": "review",
            "parentTaskId": "p-done",
            "ownerEpoch": 1,
            "subagentRole": "reviewer",
            "status": "running",
            "createdAt": "2026-12-12T00:01:00Z",
            "updatedAt": "2026-12-12T00:01:00Z"
        }));
        let perm_task = task_snapshot(serde_json::json!({
            "taskId": "t-perm",
            "title": "outside write",
            "directive": "write file",
            "ownerEpoch": 1,
            "status": "waiting",
            "pendingApproval": {
                "approvalId": "ap-1",
                "kind": "permission",
                "reason": "sandbox: path outside workspace (approval required): /tmp/outside-dir/file.txt",
                "requestedBy": "p1:implicit",
                "originInitiator": "user",
                "currentApprover": "human",
                "escalationChain": ["human"],
                "requiresHuman": true,
                "createdAt": "2026-12-12T00:02:00Z"
            },
            "createdAt": "2026-12-12T00:02:00Z",
            "updatedAt": "2026-12-12T00:02:00Z"
        }));
        {
            let mut state = rt.state.write().unwrap_or_else(|e| e.into_inner());
            state.tasks.insert(parent.task_id.clone(), parent.clone());
            state
                .tasks
                .insert(live_reviewer.task_id.clone(), live_reviewer.clone());
            state
                .tasks
                .insert(perm_task.task_id.clone(), perm_task.clone());
            state.active.insert("c-rev".to_string());
        }

        let projected = rt.project_tasks_batch(vec![parent, perm_task]);
        assert_eq!(projected[0].tree_effective_status, Some(TaskStatus::Running));
        assert_eq!(projected[0].tree_descendant_count, 1);
        assert_eq!(projected[0].tree_live_descendant_count, 1);
        assert_eq!(projected[0].execution_phase.as_deref(), Some("reviewing"));
        assert!(projected[0].attributed_project_id.is_some());
        assert!(projected[0].attributed_agent_key.is_some());
        assert_eq!(
            projected[1].target_path.as_deref(),
            Some("/tmp/outside-dir/file.txt")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_status_for_ceo_isolates_active_ids_from_foreign_projects() {
        let dir = std::env::temp_dir().join(format!(
            "ha-scope-iso-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let global_task = task_snapshot(serde_json::json!({
            "taskId": "task-global-1",
            "title": "CEO global task",
            "directive": "global",
            "projectId": ha_types::DEFAULT_GLOBAL_PROJECT_ID,
            "agentKey": ha_types::DEFAULT_CEO_AGENT_KEY,
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-17T00:00:00Z",
            "updatedAt": "2026-12-17T00:00:00Z"
        }));
        let foreign_task = task_snapshot(serde_json::json!({
            "taskId": "task-foreign-1",
            "title": "Foreign project task",
            "directive": "foreign",
            "projectId": "proj-other",
            "agentKey": "proj-other:implicit",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-17T00:01:00Z",
            "updatedAt": "2026-12-17T00:01:00Z"
        }));
        {
            let mut st = rt.write_state();
            st.tasks.insert(global_task.task_id.clone(), global_task.clone());
            st.tasks
                .insert(foreign_task.task_id.clone(), foreign_task.clone());
            st.active.insert("task-global-1".to_string());
            st.active.insert("task-foreign-1".to_string());
            st.queue.push_back("task-foreign-1".to_string());
        }

        let ceo_scope = rt.scope_status(
            ha_types::DEFAULT_CEO_AGENT_KEY,
            Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
        );
        let active_ids = ceo_scope["dagSummary"]["activeIds"]
            .as_array()
            .expect("dagSummary.activeIds");
        assert!(
            active_ids.iter().any(|v| v.as_str() == Some("task-global-1")),
            "CEO own global task should appear in CEO dagSummary.activeIds"
        );
        assert!(
            !active_ids.iter().any(|v| v.as_str() == Some("task-foreign-1")),
            "foreign project active task MUST NOT leak into CEO dagSummary.activeIds: {active_ids:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
