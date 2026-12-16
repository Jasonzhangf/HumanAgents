use super::*;
use std::path::PathBuf;
use ha_types::DEFAULT_CEO_AGENT_KEY;

#[path = "project_center.rs"]
mod project_center;
pub use project_center::ProjectCenterOptions;

pub const DEFAULT_STALL_SUSPECT_SECS: u64 = 300;

#[derive(Debug, Clone, Default)]
pub struct FoldedChatSnapshot {
    pub tail_entries: Vec<ha_types::JournalEntry>,
    pub total_effective_len: usize,
    pub first_seq: u64,
    pub latest_seq: u64,
    pub latest_rollback_seq: u64,
    pub session_boundary_ts: Option<String>,
    pub timeline_cutoff_ts: Option<String>,
    pub entries_fingerprint_hash: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct DeliverableMemoEntry {
    pub(crate) updated_at: String,
    pub(crate) owner_epoch: u64,
    pub(crate) journal_stamp: Option<(u64, u128)>,
    pub(crate) report_stamp: Option<(u64, u128)>,
    pub(crate) deliverable_content: Option<String>,
    pub(crate) full_content_available: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLiveStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub model_calls: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallChainStallDiagnosis {
    pub suspected: bool,
    pub threshold_secs: u64,
    pub chain_last_activity_at: String,
    pub chain_idle_secs: u64,
    pub stalled_task_id: String,
    pub stalled_title: String,
    pub stalled_agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_role: Option<String>,
    pub stalled_status: String,
    pub stalled_since: String,
    pub stalled_idle_secs: u64,
    pub stuck_step: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain_path: Vec<String>,
    pub superior_target: String,
    pub explicit_target: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_diagnosis: Option<CallChainStallDiagnosis>,
    pub board_lane: ha_operators::fsm::BoardLane,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_operations: Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_advice: Option<crate::ApprovalAuditAdvice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNode {
    pub key: String,
    pub role: String,
    pub name: String,
    pub live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_status: Option<AgentRuntimeStatus>,
    #[serde(default)]
    pub live_task_count: usize,
    pub report_channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default, rename = "nameLocked")]
    pub name_locked: bool,
    #[serde(default)]
    pub live_task_count: usize,
    #[serde(default = "default_true_bool")]
    pub high_concurrency: bool,
    #[serde(default = "default_proj_max")]
    pub max_concurrency: usize,
    #[serde(default)]
    pub auto_audit_enabled: bool,
    #[serde(default = "default_auto_audit_bug_threshold")]
    pub auto_audit_bug_threshold: usize,
    #[serde(default)]
    pub auto_dispatch_bugs_enabled: bool,
    #[serde(default = "default_auto_dispatch_idle_threshold")]
    pub auto_dispatch_idle_threshold: usize,
    #[serde(default = "default_auto_dispatch_cooldown_secs")]
    pub auto_dispatch_cooldown_secs: u64,
    #[serde(default)]
    pub todos: Vec<String>,
    #[serde(default)]
    pub tickets: Vec<String>,
    #[serde(default)]
    pub bugs: Vec<String>,
    #[serde(default)]
    pub agents: Vec<AgentNode>,
}

fn default_true_bool() -> bool {
    true
}
fn default_proj_max() -> usize {
    8
}
fn default_auto_audit_bug_threshold() -> usize {
    2
}
fn default_auto_dispatch_idle_threshold() -> usize {
    10
}
fn default_auto_dispatch_cooldown_secs() -> u64 {
    300
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRegistry {
    #[serde(default)]
    pub global_projects: Vec<ProjectNode>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceNode>,
}
fn to_semantic_stage(status: TaskStatus, stage: Option<TaskStage>) -> &'static str {
    ha_operators::status_projection_op::resolve_task_semantic_stage(status, stage)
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
            entry.data.insert("isHumanOrigin".into(), json!(source.is_human_origin));
            entry.data.insert("uiTagLabel".into(), json!(source.ui_tag_label));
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

    /// Single Authoritative In-Memory Execution Truth (唯一内存态运行状态出口):
    /// A task is `Running` ONLY when present in `st.active` (this process's live turn pool),
    /// and `Queued` ONLY when present in `st.queue` (this process's scheduler queue).
    /// Persisted `Running`/`Queued` statuses from a dead/restarted process that are NOT in
    /// `st.active` or `st.queue` always project to `Stopped`.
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
    /// and loads `TicketLedgerIndex` ONCE across the entire batch, precomputing parent->children
    /// and timer sets so per-task projection runs in $O(1)$ amortized.
    pub(crate) fn project_tasks_batch(&self, snaps: Vec<TaskSnapshot>) -> Vec<ProjectedTask> {
        if snaps.is_empty() {
            return Vec::new();
        }
        let now = chrono::Utc::now();
        let ticket_idx = self.load_ticket_ledger_index();
        struct PreparedTaskMeta {
            snap: TaskSnapshot,
            runtime_status: AgentRuntimeStatus,
            waiting_on_timer: bool,
            live_stats: TaskLiveStats,
            last_activity_at: String,
            stall_diagnosis: Option<CallChainStallDiagnosis>,
            has_live_subtasks: bool,
            has_live_reviewer: bool,
            is_paused: bool,
            audit_advice: Option<crate::ApprovalAuditAdvice>,
            engineering_delivery_blocked_reason: Option<String>,
        }
        let prepared: Vec<PreparedTaskMeta> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let stats_map = self
                .task_live_stats
                .read()
                .unwrap_or_else(|e| e.into_inner());
            let mut timer_task_ids: HashSet<&str> = HashSet::new();
            for tmr in st.pending_timers.values() {
                if let Some(tid) = tmr.task_id.as_deref() {
                    timer_task_ids.insert(tid);
                }
            }
            let mut live_children_flags: std::collections::HashMap<&str, (bool, bool)> =
                std::collections::HashMap::new();
            let mut children_by_parent: std::collections::HashMap<&str, Vec<&TaskSnapshot>> =
                std::collections::HashMap::with_capacity(st.tasks.len() / 2);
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
                    if effective.status != TaskStatus::Waiting
                        && effective
                            .current_owner
                            .as_deref()
                            .map(|o| o.trim().is_empty() || o == "user")
                            .unwrap_or(true)
                    {
                        effective.current_owner = effective
                            .agent_key
                            .clone()
                            .or_else(|| effective.creator_id.clone())
                            .or_else(|| Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()));
                    }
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
                        .expect("TASK_RUNTIME_STATUS_PROJECTION_TABLE must cover every boolean combination");
                    let live_stats =
                        self.resolve_task_live_stats_in_state(&st, &stats_map, &effective);
                    let (last_activity_at, stall_diagnosis) =
                        Self::compute_callchain_activity_and_stall_in_state(
                            &st,
                            &stats_map,
                            &timer_task_ids,
                            &children_by_parent,
                            &effective,
                            waiting_on_timer,
                            DEFAULT_STALL_SUSPECT_SECS,
                            now,
                        );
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
                    PreparedTaskMeta {
                        snap: effective,
                        runtime_status,
                        waiting_on_timer,
                        live_stats,
                        last_activity_at,
                        stall_diagnosis,
                        has_live_subtasks,
                        has_live_reviewer,
                        is_paused,
                        audit_advice,
                        engineering_delivery_blocked_reason,
                    }
                })
                .collect()
        };

        prepared
            .into_iter()
            .map(|p| {
                let effective = p.snap;
                let waiting_semantic_facts =
                    ha_operators::status_projection_op::WaitingSemanticFacts {
                        status: Some(effective.status),
                        has_live_reviewer: p.has_live_reviewer,
                        has_live_child: p.has_live_subtasks,
                        has_user_question: effective.pending_ask.is_some(),
                        has_human_permission_request: effective
                            .pending_approval
                            .as_ref()
                            .is_some_and(|approval| {
                                approval.kind == ha_types::ApprovalKind::Permission
                                    && approval.requires_human
                                    && approval.current_approver == "human"
                            }),
                        awaits_manager_acceptance: effective.requires_manager_acceptance,
                        awaits_review: effective.delivery_outcome
                            == Some(ha_types::DeliveryOutcome::ExecutedPendingReview)
                            || effective.stage == Some(TaskStage::ReadyForReview),
                    };
                let semantic_stage = if p.waiting_on_timer {
                    "等待定时唤醒".to_string()
                } else if let Some(stage) =
                    ha_operators::status_projection_op::resolve_waiting_semantic_stage(
                        waiting_semantic_facts,
                    )
                {
                    stage.to_string()
                } else {
                    to_semantic_stage(effective.status, effective.stage).to_string()
                };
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
                        has_live_subtasks: p.has_live_subtasks,
                        waiting_on_timer: p.waiting_on_timer,
                        is_paused: p.is_paused,
                        caller_role: None,
                        approval_channel: None,
                        engineering_delivery_blocked_reason: p.engineering_delivery_blocked_reason,
                    },
                );
                ProjectedTask {
                    snapshot: effective,
                    runtime_status: p.runtime_status,
                    semantic_stage,
                    waiting_on_timer: p.waiting_on_timer,
                    live_stats: p.live_stats,
                    last_activity_at: p.last_activity_at,
                    stall_diagnosis: p.stall_diagnosis,
                    board_lane,
                    available_operations,
                    audit_advice: p.audit_advice,
                }
            })
            .collect()
    }

    /// Single authoritative real-progress recorder governed by `STALL_PROGRESS_EVENT_TABLE`.
    /// Only durable progress events (`model.text`, `model.reasoning`, `checkpoint`, `task.input`,
    /// and `tool.result` with `ok == true`) advance `last_activity_at` and bump `tasks_version`.
    pub(crate) fn record_task_real_progress(
        &self,
        task_id: &str,
        event_kind: &str,
        succeeded: Option<bool>,
        event_ts: &str,
        step_label: Option<&str>,
    ) -> Option<String> {
        let is_progress = ha_operators::fsm::is_stall_progress_event(event_kind, succeeded);
        let parsed_new = chrono::DateTime::parse_from_rfc3339(event_ts.trim())
            .ok()
            .map(|dt| dt.with_timezone(&chrono::Utc));
        let out_ts = {
            let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
            let entry = stats_map.entry(task_id.to_string()).or_default();
            if let Some(lbl) = step_label.map(str::trim).filter(|s| !s.is_empty()) {
                entry.last_step_label = Some(lbl.chars().take(120).collect());
            }
            if is_progress {
                let parsed_old = entry
                    .last_activity_at
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&chrono::Utc));
                let should_advance = match (parsed_new, parsed_old) {
                    (Some(new_dt), Some(old_dt)) => new_dt > old_dt,
                    (Some(_), None) => true,
                    (None, None) => !event_ts.trim().is_empty(),
                    (None, Some(_)) => false,
                };
                if should_advance {
                    entry.last_activity_at = Some(event_ts.to_string());
                }
            }
            entry.last_activity_at.clone()
        };
        if is_progress {
            self.bump_tasks_version();
        }
        out_ts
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
        entry.last_step_label = Some(trimmed.chars().take(120).collect());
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

    /// Computes the effective latest execution activity timestamp across `snap` and its live
    /// call-chain subtree, plus an exact `CallChainStallDiagnosis` whenever a live node has
    /// had no progress for `>= threshold_secs`. Purely in-memory (no per-poll disk replay).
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
        let mut children_by_parent: std::collections::HashMap<&str, Vec<&TaskSnapshot>> =
            std::collections::HashMap::new();
        for child in st.tasks.values() {
            if let Some(pid) = child.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(child);
            }
        }
        Self::compute_callchain_activity_and_stall_in_state(
            &st,
            &stats_map,
            &timer_task_ids,
            &children_by_parent,
            snap,
            waiting_on_timer,
            threshold_secs,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_callchain_activity_and_stall_in_state(
        st: &crate::RuntimeState,
        stats_map: &std::collections::HashMap<String, TaskLiveStats>,
        timer_task_ids: &HashSet<&str>,
        children_by_parent: &std::collections::HashMap<&str, Vec<&TaskSnapshot>>,
        snap: &TaskSnapshot,
        waiting_on_timer: bool,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> (String, Option<CallChainStallDiagnosis>) {
        let parse_ts = |raw: &str| -> Option<chrono::DateTime<chrono::Utc>> {
            chrono::DateTime::parse_from_rfc3339(raw.trim())
                .ok()
                .map(|dt| dt.with_timezone(&chrono::Utc))
        };
        let node_last_activity = |t: &TaskSnapshot| -> (chrono::DateTime<chrono::Utc>, String) {
            let mut best_dt = parse_ts(&t.updated_at)
                .or_else(|| parse_ts(&t.created_at))
                .unwrap_or(now);
            let mut best_str = if !t.updated_at.trim().is_empty() {
                t.updated_at.clone()
            } else {
                t.created_at.clone()
            };
            if let Some(c) = t.checkpoint.as_ref() {
                if let Some(dt) = parse_ts(&c.created_at) {
                    if dt > best_dt {
                        best_dt = dt;
                        best_str = c.created_at.clone();
                    }
                }
            }
            if let Some(ls) = stats_map.get(&t.task_id) {
                if let Some(ref ts) = ls.last_activity_at {
                    if let Some(dt) = parse_ts(ts) {
                        if dt > best_dt {
                            best_dt = dt;
                            best_str = ts.clone();
                        }
                    }
                }
            }
            (best_dt, best_str)
        };
        let node_stuck_step = |t: &TaskSnapshot, eff_status: TaskStatus| -> String {
            if eff_status == TaskStatus::Queued {
                return "排队等待执行槽位".to_string();
            }
            if let Some(active_step) = t
                .plan_steps
                .iter()
                .find(|s| s.status == ha_types::PlanStepStatus::InProgress)
            {
                if !active_step.title.trim().is_empty() {
                    return format!("计划步骤：{}", active_step.title.trim());
                }
            }
            if let Some(ls) = stats_map.get(&t.task_id) {
                if let Some(ref lbl) = ls.last_step_label {
                    if !lbl.trim().is_empty() {
                        return lbl.trim().to_string();
                    }
                }
            }
            if let Some(ref ckpt) = t.checkpoint {
                if !ckpt.title.trim().is_empty() {
                    return format!("最近阶段：{}", ckpt.title.trim());
                }
            }
            to_semantic_stage(eff_status, t.stage).to_string()
        };

        let (own_dt, own_ts) = node_last_activity(snap);
        let is_live_task = matches!(
            snap.status,
            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
        );
        if !is_live_task || waiting_on_timer {
            return (own_ts, None);
        }

        // Walk live call-chain subtree under `snap.task_id` via pre-indexed `children_by_parent`.
        let has_active_upstream_dep = |t: &TaskSnapshot| -> bool {
            matches!(t.status, TaskStatus::Queued | TaskStatus::Created)
                && t.depends_on.iter().any(|dep_id| {
                    st.tasks.get(dep_id).is_some_and(|dep| {
                        !dep.archived
                            && dep.stage != Some(TaskStage::Closed)
                            && ha_operators::dag_sched_op::dependency_edge_readiness(
                                dep,
                                t.dependency_requirements.get(dep_id).copied().unwrap_or_default(),
                            ) == ha_operators::dag_sched_op::DependencyReadiness::Waiting
                            && matches!(
                                Self::effective_task_status_in_state(st, dep),
                                TaskStatus::Created
                                    | TaskStatus::Queued
                                    | TaskStatus::Running
                                    | TaskStatus::Waiting
                                    | TaskStatus::Blocked
                                    | TaskStatus::ReadyForReview
                            )
                    })
                })
        };
        if has_active_upstream_dep(snap) {
            return (own_ts, None);
        }
        let mut queue: std::collections::VecDeque<(String, Vec<String>)> =
            std::collections::VecDeque::new();
        let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
        visited.insert(snap.task_id.clone());
        queue.push_back((snap.task_id.clone(), vec![snap.task_id.clone()]));

        let mut chain_best_dt = own_dt;
        let mut chain_best_ts = own_ts.clone();
        let mut live_descendant_count: usize = 0;
        let mut stalled_leaf: Option<(TaskSnapshot, TaskStatus, chrono::DateTime<chrono::Utc>, String, u64, Vec<String>, bool)> = None;

        while let Some((cur_id, path)) = queue.pop_front() {
            let children = children_by_parent
                .get(cur_id.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut has_live_child = false;
            for &child in children {
                if child.archived {
                    continue;
                }
                let child_eff = Self::effective_task_status_in_state(st, child);
                let child_live = matches!(
                    child_eff,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                );
                if !child_live {
                    continue;
                }
                let child_timer_wait = !st.active.contains(&child.task_id)
                    && timer_task_ids.contains(child.task_id.as_str());
                if child_timer_wait {
                    continue;
                }
                has_live_child = true;
                live_descendant_count += 1;
                if visited.insert(child.task_id.clone()) {
                    let mut next_path = path.clone();
                    next_path.push(child.task_id.clone());
                    let (cdt, cts) = node_last_activity(child);
                    if cdt > chain_best_dt {
                        chain_best_dt = cdt;
                        chain_best_ts = cts.clone();
                    }
                    queue.push_back((child.task_id.clone(), next_path));
                }
            }
            if cur_id != snap.task_id && !has_live_child {
                if let Some(leaf) = st.tasks.get(&cur_id) {
                    if has_active_upstream_dep(leaf) {
                        continue;
                    }
                    let leaf_eff = Self::effective_task_status_in_state(st, leaf);
                    let (ldt, lts) = node_last_activity(leaf);
                    let lidle = now.signed_duration_since(ldt).num_seconds().max(0) as u64;
                    if lidle >= threshold_secs {
                        let replace = stalled_leaf
                            .as_ref()
                            .map(|prev| lidle > prev.4)
                            .unwrap_or(true);
                        if replace {
                            stalled_leaf = Some((leaf.clone(), leaf_eff, ldt, lts, lidle, path, true));
                        }
                    }
                }
            }
        }

        let chain_idle_secs = now.signed_duration_since(chain_best_dt).num_seconds().max(0) as u64;
        let chosen = if let Some(leaf_info) = stalled_leaf {
            Some(leaf_info)
        } else if live_descendant_count == 0 && chain_idle_secs >= threshold_secs {
            Some((
                snap.clone(),
                snap.status,
                own_dt,
                own_ts.clone(),
                chain_idle_secs,
                vec![snap.task_id.clone()],
                false,
            ))
        } else {
            None
        };

        let Some((stalled_snap, stalled_eff, _sdt, stalled_since, stalled_idle_secs, call_chain_path, _is_child)) = chosen else {
            return (chain_best_ts, None);
        };

        let stalled_agent_key = stalled_snap
            .current_owner
            .clone()
            .or_else(|| stalled_snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
        let proj_id = stalled_snap
            .project_id
            .as_deref()
            .or(snap.project_id.as_deref())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let explicit_target = if ha_types::is_global_project(proj_id) {
            DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            ha_types::default_explicit_agent_for_project(proj_id)
        };
        let parent_agent = stalled_snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .and_then(|p| p.current_owner.clone().or_else(|| p.agent_key.clone()))
            .filter(|k| !k.trim().is_empty() && k != "user" && *k != stalled_agent_key);
        let creator_agent = stalled_snap
            .creator_id
            .clone()
            .filter(|k| !k.trim().is_empty() && k != "user" && *k != stalled_agent_key);
        let superior_target = parent_agent
            .or(creator_agent)
            .unwrap_or_else(|| {
                if stalled_agent_key == explicit_target {
                    DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    explicit_target.clone()
                }
            });
        let stuck_step = node_stuck_step(&stalled_snap, stalled_eff);
        let stalled_role = stalled_snap
            .subagent_role
            .map(|r| format!("{r:?}").to_lowercase());
        let stalled_status = serde_json::to_value(stalled_eff)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| "running".to_string());

        let diag = CallChainStallDiagnosis {
            suspected: true,
            threshold_secs,
            chain_last_activity_at: chain_best_ts.clone(),
            chain_idle_secs,
            stalled_task_id: stalled_snap.task_id.clone(),
            stalled_title: stalled_snap.title.clone(),
            stalled_agent_key,
            stalled_role,
            stalled_status,
            stalled_since,
            stalled_idle_secs,
            stuck_step,
            call_chain_path,
            superior_target,
            explicit_target,
        };
        (chain_best_ts, Some(diag))
    }

    fn resolve_task_live_stats_in_state(
        &self,
        st: &crate::RuntimeState,
        stats_map: &std::collections::HashMap<String, TaskLiveStats>,
        snap: &TaskSnapshot,
    ) -> TaskLiveStats {
        let mut stats = stats_map.get(&snap.task_id).cloned().unwrap_or_default();
        if stats.provider_id.is_none() || stats.model.is_none() {
            let role_key = ha_operators::provider_routing_op::role_routing_key_for_task(snap);
            let role_cfg = ha_operators::provider_routing_op::resolve_role_default_config(
                role_key,
                &st.subagent_defaults,
            );
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let role_model = role_cfg
                .and_then(|c| c.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let snap_provider = snap
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let effective_pid = (if snap.subagent_role.is_some() {
                role_provider.or(snap_provider)
            } else {
                snap_provider.or(role_provider)
            })
            .or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            let found = effective_pid.and_then(|pid| {
                st.provider_pool
                    .get(pid)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
            });
            if stats.provider_id.is_none() {
                stats.provider_id = effective_pid
                    .map(|p| ha_config::canonical_provider_id(p).to_string())
                    .or_else(|| Some("default".to_string()));
            }
            if stats.model.is_none() {
                stats.model = found
                    .and_then(|entry| {
                        ha_operators::provider_routing_op::resolve_model_for_provider_entry(
                            entry,
                            snap.model_override.as_deref(),
                            role_model,
                            role_provider,
                            st.default_provider_id.as_deref(),
                            st.default_model_id.as_deref(),
                            snap_provider,
                        )
                    })
                    .or_else(|| {
                        snap.model_override
                            .as_deref()
                            .or(role_model)
                            .or(st.default_model_id.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                    .or_else(|| Some(self.config.default_endpoint.model.clone()));
            }
        }
        stats
    }

    /// Builds runtime metadata without iterating or projecting any task list (`O(1)`).
    pub fn runtime_status_without_tasks(&self) -> Value {
        let (active_count, queued_count) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (st.active.len(), st.queue.len())
        };
        let def = &self.config.default_endpoint;
        let (default_id, providers) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let def_id = st
                .default_provider_id
                .clone()
                .map(|id| ha_config::canonical_provider_id(&id).to_string())
                .filter(|id| st.provider_pool.get(id).map(|e| e.enabled).unwrap_or(false))
                .unwrap_or_else(|| {
                    if def.protocol == ha_types::ProviderProtocol::Anthropic {
                        "rcc-anthropic".to_string()
                    } else {
                        "rcc-responses".to_string()
                    }
                });
            let mut list: Vec<Value> = st
                .provider_pool
                .values()
                .filter(|e| e.enabled)
                .map(|e| {
                    let oauth_authorized = if e.kind == "codex-oauth" {
                        Some(self.codex_oauth_status(&e.id).authorized)
                    } else {
                        None
                    };
                    json!({
                        "id": e.id,
                        "kind": e.kind,
                        "label": e.label,
                        "model": e.model.clone().unwrap_or_else(|| {
                            if e.kind == "http" { def.model.clone() } else { String::new() }
                        }),
                        "protocol": e.protocol,
                        "oauthAuthorized": oauth_authorized,
                        "isDefault": e.id == def_id,
                    })
                })
                .collect();
            list.sort_by(|a, b| {
                let da = a.get("isDefault").and_then(|v| v.as_bool()).unwrap_or(false);
                let db = b.get("isDefault").and_then(|v| v.as_bool()).unwrap_or(false);
                db.cmp(&da).then_with(|| {
                    let ia = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let ib = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    ia.cmp(ib)
                })
            });
            (def_id, list)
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
            "defaultProvider": default_id,
            "defaultModel": def.model,
            "providers": providers,
            "startupGate": self.get_startup_inference_gate(),
            "pauseState": self.get_inference_pause_state(),
            "topology": self.get_runtime_topology(),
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
        let caller_proj_id = ha_types::project_id_from_agent_key(admitted.scope.caller_agent_key());
        let s11_by_id: HashMap<&str, &ha_types::ProjectedTaskBoardFacts> = admitted
            .projected_tasks
            .iter()
            .map(|f| (f.task_id.as_str(), f))
            .collect();
        let (global_busy, active_snapshot, proj_meta, workspaces_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let meta = scoped_project_id.and_then(|pid| {
                st.workspaces
                    .global_projects
                    .iter()
                    .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                    .find(|p| p.id == pid)
                    .map(|p| json!({ "id": p.id, "name": p.name, "cwd": p.cwd }))
            });
            (st.active.len(), st.active.clone(), meta, st.workspaces.workspaces.clone())
        };
        let project_busy = tasks
            .iter()
            .filter(|t| {
                s11_by_id
                    .get(t.snapshot.task_id.as_str())
                    .map(|f| f.runtime_status)
                    .unwrap_or(t.runtime_status)
                    == AgentRuntimeStatus::Busy
            })
            .count();
        let global_max = self.effective_max_concurrency().max(2);
        let global_free = global_max.saturating_sub(global_busy);
        let available_slots = global_free;
        let (mut running_count, mut queued_count, mut created_count, mut blocked_count, mut succeeded_count, mut stopped_count, mut failed_count) =
            (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        for t in tasks {
            let eff_status = s11_by_id
                .get(t.snapshot.task_id.as_str())
                .map(|f| f.effective_status)
                .unwrap_or(t.snapshot.status);
            match eff_status {
                TaskStatus::Running => running_count += 1,
                TaskStatus::Queued => queued_count += 1,
                TaskStatus::Created => created_count += 1,
                TaskStatus::Blocked | TaskStatus::Waiting => blocked_count += 1,
                TaskStatus::Succeeded => succeeded_count += 1,
                TaskStatus::Stopped => stopped_count += 1,
                TaskStatus::Failed => failed_count += 1,
                TaskStatus::ReadyForReview => {}
            }
        }
        let active_count = running_count + queued_count + created_count;
        let (dag_summary, diagnosis) = {
            let scoped: HashMap<String, TaskSnapshot> = tasks
                .iter()
                .map(|t| (t.snapshot.task_id.clone(), t.snapshot.clone()))
                .collect();
            let qset: HashSet<String> = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .queue
                .iter()
                .cloned()
                .collect();
            (
                ha_operators::dag_sched_op::summarize_dag_state(&scoped, &active_snapshot),
                ha_operators::dag_sched_op::diagnose_manager_scope(
                    &scoped,
                    &active_snapshot,
                    &qset,
                    available_slots,
                ),
            )
        };
        let compact_tasks: Vec<Value> = tasks
            .iter()
            .take(30)
            .map(|t| {
                let s = &t.snapshot;
                let s11 = s11_by_id.get(s.task_id.as_str());
                let eff_status = s11.map(|f| f.effective_status).unwrap_or(s.status);
                let rt_status = s11.map(|f| f.runtime_status).unwrap_or(t.runtime_status);
                let brief: String = s
                    .checkpoint
                    .as_ref()
                    .map(|c| c.summary.as_str())
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or(&s.title)
                    .chars()
                    .take(120)
                    .collect();
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "status": eff_status,
                    "semanticStage": t.semantic_stage,
                    "runtimeStatus": rt_status,
                    "agentKey": s.agent_key,
                    "projectId": s.project_id,
                    "currentOwner": s.current_owner,
                    "parentTaskId": s.parent_task_id,
                    "dependsOn": s.depends_on,
                    "dependencyRequirements": s.dependency_requirements,
                    "deliveryEventId": s.checkpoint.as_ref().map(|checkpoint| checkpoint.checkpoint_id.as_str()),
                    "deliveryVersion": s.delivery_version,
                    "writeScope": s.write_scope,
                    "createdAt": s.created_at,
                    "updatedAt": s.updated_at,
                    "summary": brief,
                })
            })
            .collect();
        let workspaces_summary: Vec<Value> = workspaces_snapshot
            .iter()
            .filter_map(|w| {
                let projs: Vec<Value> = w
                    .projects
                    .iter()
                    .filter(|p| {
                        admitted.can_see_foreign_projects
                            || (!caller_proj_id.is_empty() && caller_proj_id == p.id)
                    })
                    .map(|p| {
                        // Core encapsulation boundary: external callers only see `<project>:explicit`;
                        // `<project>:implicit` is private to that project and only exposed to same-project callers.
                        if !caller_proj_id.is_empty() && caller_proj_id == p.id {
                            json!({
                                "projectId": p.id,
                                "name": p.name,
                                "cwd": p.cwd,
                                "explicitAgentKey": ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                                "implicitAgentKey": ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Implicit),
                            })
                        } else {
                            json!({
                                "projectId": p.id,
                                "name": p.name,
                                "cwd": p.cwd,
                                "explicitAgentKey": ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                            })
                        }
                    })
                    .collect();
                if !admitted.can_see_foreign_projects && projs.is_empty() {
                    return None;
                }
                Some(json!({
                    "workspaceId": w.id,
                    "name": w.name,
                    "cwd": w.cwd,
                    "projects": projs,
                }))
            })
            .collect();
        let downstream_runtimes: Vec<Value> = tasks
            .iter()
            .filter(|t| {
                let eff_status = s11_by_id
                    .get(t.snapshot.task_id.as_str())
                    .map(|f| f.effective_status)
                    .unwrap_or(t.snapshot.status);
                matches!(
                    eff_status,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created | TaskStatus::Waiting
                )
            })
            .take(16)
            .map(|t| {
                let s = &t.snapshot;
                let eff_status = s11_by_id
                    .get(s.task_id.as_str())
                    .map(|f| f.effective_status)
                    .unwrap_or(s.status);
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "status": eff_status,
                    "agentKey": s.agent_key,
                    "subagentRole": s.subagent_role,
                    "writeScope": s.write_scope,
                    "dependsOn": s.depends_on,
                    "dependencyRequirements": s.dependency_requirements,
                    "deliveryEventId": s.checkpoint.as_ref().map(|checkpoint| checkpoint.checkpoint_id.as_str()),
                    "deliveryVersion": s.delivery_version,
                    "editableInQueue": matches!(eff_status, TaskStatus::Queued | TaskStatus::Created),
                })
            })
            .collect();
        json!({
            "scope": scoped_project_id.unwrap_or("global"),
            "callerAgentKey": caller_agent_key,
            "project": proj_meta,
            "workspaces": workspaces_summary,
            "downstreamRuntimes": downstream_runtimes,
            "dagSummary": dag_summary,
            "diagnosis": diagnosis,
            "stats": {
                "total": tasks.len(),
                "succeeded": succeeded_count,
                "blocked": blocked_count,
                "failed": failed_count,
                "activeAgents": active_count,
            },
            "tasksSummary": {
                "total": tasks.len(),
                "running": running_count,
                "queued": queued_count,
                "succeeded": succeeded_count,
                "blocked": blocked_count,
                "stopped": stopped_count,
                "failed": failed_count,
            },
            "tasks": compact_tasks,
            "resources": {
                "globalMaxConcurrency": self.config.max_concurrent_tasks,
                "projectMaxConcurrency": global_max,
                "highConcurrency": true,
                "globalBusyCount": global_busy,
                "projectBusyCount": project_busy,
                "availableSlots": available_slots,
            },
            "contextWindowTokens": self.config.context_window_tokens,
        })
    }

    /// Single authoritative non-UI state projection entry/exit:
    /// converges `scope_status`, structured `tickets.jsonl`, `tasks`, board lanes, and pending approvals
    /// so `board.read`, `GET /api/agents/{key}/state`, and internal callers never drift.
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
        let mut lanes = serde_json::Map::new();
        let lane = |target_lane: ha_types::ProjectedBoardLaneKind| -> Vec<Value> {
            tasks
                .iter()
                .filter(|t| {
                    s11_by_id
                        .get(t.snapshot.task_id.as_str())
                        .is_some_and(|f| f.board_lane == target_lane)
                })
                .map(|t| {
                    let board_lane = s11_by_id
                        .get(t.snapshot.task_id.as_str())
                        .map(|f| f.board_lane)
                        .unwrap_or(target_lane);
                    json!({
                        "taskId": t.snapshot.task_id,
                        "ticketId": t.snapshot.ticket_id,
                        "title": t.snapshot.title,
                        "status": t.snapshot.status,
                        "boardLane": board_lane,
                        "semanticStage": t.semantic_stage,
                        "agentKey": t.snapshot.agent_key,
                        "currentOwner": t.snapshot.current_owner,
                        "updatedAt": t.snapshot.updated_at,
                        "lastActivityAt": t.last_activity_at,
                        "availableOperations": t.available_operations,
                    })
                })
                .collect()
        };
        lanes.insert("running".into(), json!(lane(ha_types::ProjectedBoardLaneKind::Running)));
        lanes.insert("waiting".into(), json!(lane(ha_types::ProjectedBoardLaneKind::Waiting)));
        lanes.insert("readyForReview".into(), json!(lane(ha_types::ProjectedBoardLaneKind::ReadyForReview)));
        lanes.insert(
            "completedRecent".into(),
            json!(lane(ha_types::ProjectedBoardLaneKind::Completed)
                .into_iter()
                .take(12)
                .collect::<Vec<_>>()),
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

    /// Distinct session-metadata reader for `session.list` (decoupled from `board.read`):
    /// reports session chat count, active tasks, and local error-slot title index.
    pub fn list_agent_sessions_summary(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let chat_count = self.read_chat_history(Some(caller_agent_key)).len();
        let error_slots = self.list_session_error_slot(caller_agent_key);
        let agent_tasks = self.list_tasks_for_agent(Some(caller_agent_key));
        let active_count = agent_tasks
            .iter()
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::Blocked))
            .count();
        let sessions: Vec<Value> = agent_tasks
            .iter()
            .take(20)
            .map(|t| {
                json!({
                    "taskId": t.snapshot.task_id,
                    "ticketId": t.snapshot.ticket_id,
                    "title": t.snapshot.title,
                    "status": t.snapshot.status,
                    "agentKey": t.snapshot.agent_key,
                    "projectId": t.snapshot.project_id,
                    "checkpointCount": t.snapshot.checkpoints.len(),
                    "updatedAt": t.snapshot.updated_at,
                })
            })
            .collect();
        json!({
            "agentKey": caller_agent_key,
            "projectId": project_id,
            "chatMessageCount": chat_count,
            "activeSessionTasks": active_count,
            "errorSlotCount": error_slots.len(),
            "errorSlots": error_slots,
            "sessions": sessions,
            "tasks": agent_tasks,
        })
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
        content
            .replace(['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}'], "")
            .trim()
            .to_string()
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
        let cleaned = Self::strip_zero_width_and_trim(content);
        if role == "assistant" && images.is_empty() && cleaned.is_empty() {
            return Ok(());
        }
        let persisted_content = if role == "assistant" {
            cleaned.as_str()
        } else {
            content
        };
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String(role.to_string()));
        m.insert("content".into(), Value::String(persisted_content.to_string()));
        if let Some(tid) = task_id {
            m.insert("taskId".into(), Value::String(tid.to_string()));
        }
        if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
            m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
        }
        if role == "user" {
            if let Some(pid) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
                m.insert("providerId".into(), Value::String(pid.to_string()));
            }
        }
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                m.insert("images".into(), v);
            }
        }
        self.store.append(&self.chat_path(agent_key), "chat.message", m)?;
        self.broadcast_update(
            "chat.message",
            json!({ "role": role, "agentKey": agent_key, "taskId": task_id }),
        );
        Ok(())
    }

    /// Appends a structured human-facing event card (`audience: "human"`, `eventCard: {...}`)
    /// into an Explicit/CEO session chat. Never includes internal agent tool instructions
    /// (`checkpoint.read`, `plan.update`, `turn.end`, etc.).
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
        let _ = self.store.append(&self.chat_path(Some(agent_key)), "chat.message", m);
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

}

#[derive(Debug, Clone, Default)]
pub struct TaskConclusionMeta {
    pub task_title: String,
    pub task_outcome: String,
    pub delivery_outcome: Option<String>,
    pub conclusion_summary: Option<String>,
    pub delegated_steps: Vec<Value>,
    pub checkpoint_id: Option<String>,
    pub owner_epoch: Option<u64>,
}

impl KernelRuntime {
    pub fn append_task_conclusion_chat_with_meta(
        &self,
        content: &str,
        agent_key: &str,
        task_id: &str,
        meta: Option<&TaskConclusionMeta>,
    ) {
        let trimmed = content.trim();
        if trimmed.is_empty() || agent_key.trim().is_empty() {
            return;
        }
        let incoming_checkpoint_id = meta
            .and_then(|x| x.checkpoint_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let incoming_owner_epoch = meta.and_then(|x| x.owner_epoch).filter(|&ep| ep > 0);
        let history = self.read_chat_history(Some(agent_key));
        let mut dedupe_facts = ha_operators::fsm::TaskConclusionChatDedupeFacts {
            same_checkpoint_id: false,
            same_owner_epoch: false,
            same_trimmed_body: false,
            legacy_both_unversioned_same_task_conclusion: false,
        };
        for e in history
            .iter()
            .rev()
            .take_while(|e| e.data.get("role").and_then(Value::as_str) != Some("user"))
        {
            if e.data.get("taskId").and_then(Value::as_str) != Some(task_id) {
                continue;
            }
            let existing_is_conclusion = e
                .data
                .get("isTaskConclusion")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let existing_checkpoint_id = e
                .data
                .get("conclusionCheckpointId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let existing_owner_epoch = e
                .data
                .get("conclusionOwnerEpoch")
                .and_then(Value::as_u64)
                .filter(|&ep| ep > 0);
            if let (Some(a), Some(b)) = (existing_checkpoint_id, incoming_checkpoint_id) {
                if a == b {
                    dedupe_facts.same_checkpoint_id = true;
                }
            }
            if existing_is_conclusion {
                if let (Some(a), Some(b)) = (existing_owner_epoch, incoming_owner_epoch) {
                    if a == b {
                        dedupe_facts.same_owner_epoch = true;
                    }
                }
            }
            if e.data.get("role").and_then(Value::as_str) == Some("assistant")
                && e.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.trim() == trimmed)
            {
                dedupe_facts.same_trimmed_body = true;
            }
            if existing_is_conclusion
                && existing_checkpoint_id.is_none()
                && existing_owner_epoch.is_none()
                && incoming_checkpoint_id.is_none()
                && incoming_owner_epoch.is_none()
            {
                dedupe_facts.legacy_both_unversioned_same_task_conclusion = true;
            }
        }
        if ha_operators::fsm::evaluate_task_conclusion_chat_dedupe(dedupe_facts)
            == ha_operators::fsm::TaskConclusionChatDedupeAction::SkipDuplicate
        {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("assistant".to_string()));
        m.insert("content".into(), Value::String(trimmed.to_string()));
        m.insert("taskId".into(), Value::String(task_id.to_string()));
        m.insert("isTaskConclusion".into(), Value::Bool(true));
        if let Some(ckpt_id) = incoming_checkpoint_id {
            m.insert(
                "conclusionCheckpointId".into(),
                Value::String(ckpt_id.to_string()),
            );
        }
        if let Some(epoch) = incoming_owner_epoch {
            m.insert("conclusionOwnerEpoch".into(), Value::from(epoch));
        }
        let task_outcome = meta
            .map(|x| x.task_outcome.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("succeeded");
        if let Some(meta) = meta {
            if !meta.task_title.trim().is_empty() {
                m.insert(
                    "taskTitle".into(),
                    Value::String(meta.task_title.trim().to_string()),
                );
            }
            if !meta.task_outcome.trim().is_empty() {
                m.insert(
                    "taskOutcome".into(),
                    Value::String(meta.task_outcome.trim().to_string()),
                );
            }
            if let Some(deliv) = meta
                .delivery_outcome
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                m.insert("deliveryOutcome".into(), Value::String(deliv.to_string()));
            }
            if let Some(sum) = meta
                .conclusion_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                m.insert("conclusionSummary".into(), Value::String(sum.to_string()));
            }
            if !meta.delegated_steps.is_empty() {
                m.insert(
                    "delegatedSteps".into(),
                    Value::Array(meta.delegated_steps.clone()),
                );
            }
        }
        let _ = self.store.append(&self.chat_path(Some(agent_key)), "chat.message", m);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "assistant",
                "agentKey": agent_key,
                "taskId": task_id,
                "isTaskConclusion": true,
                "taskOutcome": task_outcome,
            }),
        );
    }

    pub fn fold_effective_chat_entries(
        entries: Vec<ha_types::JournalEntry>,
    ) -> Vec<ha_types::JournalEntry> {
        let mut effective = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry.kind.as_str() {
                "chat.rollback" => {
                    if let Some(before_seq) = entry.data.get("beforeSeq").and_then(Value::as_u64) {
                        effective.retain(|e: &ha_types::JournalEntry| e.seq < before_seq);
                    }
                }
                "chat.clear" => {
                    effective.clear();
                }
                "chat.session_new" | "chat.compact" => {
                    effective.clear();
                    effective.push(entry);
                }
                _ => {
                    effective.push(entry);
                }
            }
        }
        effective
    }

    /// Instance-scoped file-stamp-validated single-pass folded chat cache.
    /// Eliminates repeated full `chat.jsonl` disk reads (3-12 MB) across ETag check,
    /// rollback sequence lookup, session boundary cutoff, and message slicing.
    pub fn load_folded_chat_snapshot(&self, agent_key: Option<&str>) -> Arc<FoldedChatSnapshot> {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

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
        let mut latest_rollback_seq: u64 = 0;
        let mut session_boundary_ts: Option<String> = None;
        let mut timeline_cutoff_ts: Option<String> = None;
        for e in &raw {
            match e.kind.as_str() {
                "chat.clear" | "chat.session_new" => {
                    latest_rollback_seq = e.seq;
                    session_boundary_ts = Some(e.ts.clone());
                    timeline_cutoff_ts = Some(e.ts.clone());
                }
                "chat.compact" => {
                    latest_rollback_seq = e.seq;
                    timeline_cutoff_ts = Some(e.ts.clone());
                }
                "chat.rollback" => {
                    latest_rollback_seq = e.seq;
                }
                _ => {}
            }
        }
        let mut effective = Self::fold_effective_chat_entries(raw);
        let total_effective_len = effective.len();
        if effective.len() > 200 {
            let drain_end = effective.len() - 200;
            effective.drain(..drain_end);
        }
        let first_seq = effective.first().map(|e| e.seq).unwrap_or(0);
        let latest_seq = effective.last().map(|e| e.seq).unwrap_or(0);
        let mut hasher = DefaultHasher::new();
        effective.len().hash(&mut hasher);
        first_seq.hash(&mut hasher);
        latest_seq.hash(&mut hasher);
        latest_rollback_seq.hash(&mut hasher);
        timeline_cutoff_ts.hash(&mut hasher);
        for m in &effective {
            m.seq.hash(&mut hasher);
            m.ts.hash(&mut hasher);
        }
        let snap = Arc::new(FoldedChatSnapshot {
            tail_entries: effective,
            total_effective_len,
            first_seq,
            latest_seq,
            latest_rollback_seq,
            session_boundary_ts,
            timeline_cutoff_ts,
            entries_fingerprint_hash: hasher.finish(),
        });
        {
            let mut guard = self
                .projection_caches
                .chat_cache
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if guard.len() >= 128 && !guard.contains_key(&path) {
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
        if snap.total_effective_len <= 200 {
            return snap
                .tail_entries
                .iter()
                .filter(|e| e.seq < before_seq)
                .cloned()
                .collect();
        }
        let raw = self.store.replay(&self.chat_path(agent_key));
        let mut effective = Self::fold_effective_chat_entries(raw);
        effective.retain(|e| e.seq < before_seq);
        if effective.len() > 200 {
            let drain_end = effective.len() - 200;
            effective.drain(..drain_end);
        }
        effective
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
        use ha_operators::fsm::board_fsm_op::{classify_board_lane, BoardLane};
        let cutoff = self.latest_chat_timeline_cutoff_ts(agent_key)?;
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff).ok();
        tasks.retain(|pt| {
            let is_active = !matches!(
                classify_board_lane(&pt.snapshot),
                BoardLane::Completed | BoardLane::Archived
            );
            if is_active {
                return true;
            }
            if let (Some(c_dt), Ok(t_dt)) = (
                cutoff_dt,
                chrono::DateTime::parse_from_rfc3339(&pt.snapshot.created_at),
            ) {
                t_dt > c_dt
            } else {
                pt.snapshot.created_at.as_str() > cutoff.as_str()
            }
        });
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

    /// Rolls back `agent_key`'s chat journal, shared main session task journal/checkpoints,
    /// in-memory `live_turn_contexts`, and post-cutoff tasks strictly before `seq`.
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

    /// Commits a non-destructive `"chat.rollback"` marker in `chat.jsonl`, stops active turns
    /// on `agent_key`, rewinds shared main task journal/checkpoints, and stops & archives
    /// post-cutoff tasks.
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

        let cutoff_ts = target_entry.ts.clone();
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff_ts).ok();
        let target_content = target_entry
            .data
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let kept_count = entries.iter().filter(|e| e.seq < seq).count();
        let removed_task_ids: std::collections::HashSet<String> = entries
            .iter()
            .filter(|e| e.seq >= seq)
            .filter_map(|e| e.data.get("taskId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        // Stop any active turns on this agent BEFORE appending rollback / rewinding journals.
        let _ = self
            .stop_agent_cascade(agent_key, "session-rerun-rollback")
            .await;

        let mut rollback_data = BTreeMap::new();
        rollback_data.insert("beforeSeq".into(), Value::from(seq));
        rollback_data.insert("cutoffTs".into(), Value::String(cutoff_ts.clone()));
        self.store
            .append(&chat_path, "chat.rollback", rollback_data)?;

        let ts_at_or_after = |ts: &str| -> bool {
            if let (Some(c_dt), Ok(e_dt)) =
                (cutoff_dt, chrono::DateTime::parse_from_rfc3339(ts))
            {
                return e_dt >= c_dt;
            }
            ts >= cutoff_ts.as_str()
        };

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

        for (tid, _, _) in &owned_tasks {
            self.clear_live_turn_context(tid);
        }

        let mut to_archive: Vec<String> = Vec::new();
        let mut archived_task_ids: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut rewound_task_ids: Vec<String> = Vec::new();

        for (tid, created_at, is_shared_main) in owned_tasks {
            if ts_at_or_after(&created_at)
                || (!is_shared_main && removed_task_ids.contains(&tid))
            {
                to_archive.push(tid.clone());
                archived_task_ids.insert(tid);
                continue;
            }
            if !is_shared_main {
                continue;
            }
            let jpath = self.store.journal_path(&tid);
            let kept_entries = self.store.update_atomic(&jpath, |jentries| {
                let mut filtered: Vec<ha_types::JournalEntry> = jentries
                    .into_iter()
                    .filter(|e| !ts_at_or_after(&e.ts))
                    .collect();
                // Handle mirror-to-chat ordering where `task.input` was written milliseconds
                // before `target_entry` in `chat_path`.
                if !target_content.is_empty() {
                    let matches_mirrored_input = filtered.last().is_some_and(|e| {
                        if e.kind != "task.input" {
                            return false;
                        }
                        let within_5s = match (
                            cutoff_dt,
                            chrono::DateTime::parse_from_rfc3339(&e.ts).ok(),
                        ) {
                            (Some(c), Some(t)) => {
                                let d = c.signed_duration_since(t).num_milliseconds();
                                (0..=5_000).contains(&d)
                            }
                            _ => false,
                        };
                        if !within_5s {
                            return false;
                        }
                        let txt = e
                            .data
                            .get("rawUserText")
                            .or_else(|| e.data.get("text"))
                            .or_else(|| e.data.get("directive"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        txt == target_content
                    });
                    if matches_mirrored_input {
                        if let Some(popped) = filtered.pop() {
                            let pop_dt = chrono::DateTime::parse_from_rfc3339(&popped.ts).ok();
                            while let Some(prev) = filtered.last() {
                                if !matches!(
                                    prev.kind.as_str(),
                                    "task.reopened" | "task.queued" | "task.started"
                                ) {
                                    break;
                                }
                                let close_in_time = match (
                                    pop_dt,
                                    chrono::DateTime::parse_from_rfc3339(&prev.ts).ok(),
                                ) {
                                    (Some(p), Some(t)) => {
                                        let d = p.signed_duration_since(t).num_milliseconds();
                                        (0..=5_000).contains(&d)
                                    }
                                    _ => false,
                                };
                                if close_in_time {
                                    filtered.pop();
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
                filtered
            })?;
            let has_created = kept_entries.iter().any(|e| e.kind == "task.created");
            if !has_created {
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
                    let _ = self.store.append(&jpath, "task.stopped", stop_data);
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

        // Also stop & archive any non-archived child/delegated tasks created at or after cutoff_ts.
        let rewound_set: std::collections::HashSet<String> =
            rewound_task_ids.iter().cloned().collect();
        let child_to_archive: Vec<String> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| !t.archived && !archived_task_ids.contains(&t.task_id))
                .filter(|t| {
                    let from_parent = t.parent_task_id.as_deref().is_some_and(|pid| {
                        archived_task_ids.contains(pid) || rewound_set.contains(pid)
                    });
                    let created_by_agent = t.creator_id.as_deref() == Some(agent_key);
                    (from_parent || created_by_agent) && ts_at_or_after(&t.created_at)
                })
                .map(|t| t.task_id.clone())
                .collect()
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
            "keptMessages": kept_count,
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
        if seq == 0 {
            return Err(ha_types::KernelError::Invalid("seq 必须大于 0".into()));
        }
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ha_types::KernelError::Invalid("重跑输入不能为空".into()));
        }
        let chat_path = self.chat_path(Some(agent_key));
        let effective_entries = Self::fold_effective_chat_entries(self.store.replay(&chat_path));
        let target_entry = effective_entries
            .iter()
            .find(|e| e.seq == seq)
            .cloned()
            .ok_or_else(|| ha_types::KernelError::Invalid(format!("未找到消息 #{seq}")))?;
        if target_entry.data.get("role").and_then(Value::as_str) != Some("user") {
            return Err(ha_types::KernelError::Invalid(format!(
                "消息 #{seq} 不是用户消息，无法重跑"
            )));
        }

        let explicit_provider = provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let entry_provider = target_entry
            .data
            .get("providerId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let linked_task_provider = target_entry
            .data
            .get("taskId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|tid| {
                self.read_state()
                    .tasks
                    .get(tid)
                    .and_then(|t| t.provider_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            });
        let inherited_provider = explicit_provider
            .or(entry_provider)
            .or(linked_task_provider);

        let inherited_images = if !images.is_empty() {
            images
        } else {
            target_entry
                .data
                .get("images")
                .and_then(|v| serde_json::from_value::<Vec<ImageAttachment>>(v.clone()).ok())
                .unwrap_or_default()
        };

        let prepared = self
            .prepare_chat_intake(
                trimmed,
                Some(agent_key),
                None,
                inherited_images,
                inherited_provider.as_deref(),
                None,
                None,
                Some((seq, target_entry.ts.as_str())),
            )
            .await?;

        let rollback = match self
            .commit_rollback_session_before_seq(agent_key, seq, &target_entry)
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

    /// Single-entry runtime facade for error sample inspection (prevents ha-server -> ha-operators bypass).
    pub fn load_recent_error_samples(
        &self,
        limit: usize,
    ) -> Vec<ha_operators::error_sample_op::ErrorSampleIndexEntry> {
        ha_operators::error_sample_op::load_recent_error_samples(self.data_root(), limit)
    }

    /// Single-entry runtime facade for dispatch event log inspection.
    pub fn load_dispatch_events(
        &self,
        root_task_id: Option<&str>,
        limit: usize,
    ) -> Vec<ha_operators::dispatch_log_op::DispatchLogEvent> {
        ha_operators::dispatch_log_op::load_dispatch_events(self.data_root(), root_task_id, limit)
    }

    /// Single-entry runtime facade for workspace instruction token breakdown.
    pub fn inspect_workspace_instructions(
        &self,
        cwd: Option<&str>,
    ) -> ha_operators::context_op::WorkspaceInstructionsBreakdown {
        ha_operators::context_op::inspect_workspace_instructions(cwd)
    }

    /// Single-exit authoritative UI status projection computed under one read lock from
    /// live `tasks`, `active` runtime status, and registered projects/agents via `S11_BOARD_PROJECTION`.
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
}
