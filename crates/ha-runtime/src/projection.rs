use super::*;
use std::path::PathBuf;
use ha_types::DEFAULT_CEO_AGENT_KEY;

#[path = "project_center.rs"]
mod project_center;

pub const DEFAULT_STALL_SUSPECT_SECS: u64 = 300;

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
    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    pub fn broadcast_update(&self, kind: &str, payload: Value) {
        debug_assert!(
            ha_config::lookup_runtime_event(kind).is_some(),
            "unregistered runtime event `{kind}` missing from ha_config::RUNTIME_EVENTS_TABLE"
        );
        if ha_config::should_event_bump_tasks_version(kind) {
            self.bump_tasks_version();
        }
        let _ = self.event_tx.send(json!({ "kind": kind, "data": payload }));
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

    pub(crate) fn project_task_owned(&self, mut effective: TaskSnapshot) -> ProjectedTask {
        let (eff_status, waiting_on_timer, audit_advice) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let eff = Self::effective_task_status_in_state(&st, &effective);
            let is_active = eff == TaskStatus::Running;
            let wot = !is_active
                && st
                    .pending_timers
                    .values()
                    .any(|tmr| tmr.task_id.as_deref() == Some(effective.task_id.as_str()));
            let audit = st.approval_audits.get(&effective.task_id).cloned();
            (eff, wot, audit)
        };
        effective.status = eff_status;
        let is_active = eff_status == TaskStatus::Running;
        let is_queued = eff_status == TaskStatus::Queued;
        if effective.status != TaskStatus::Waiting
            && effective
                .current_owner
                .as_deref()
                .map(|o| o.trim().is_empty() || o == "user")
                .unwrap_or(true)
        {
            effective.current_owner = effective
                .active_lease
                .as_ref()
                .map(|l| l.holder.clone())
                .or_else(|| effective.agent_key.clone())
                .or_else(|| effective.creator_id.clone())
                .or_else(|| Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()));
        }
        // Passive Projection Invariant: read-only projection NEVER fabricates a synthetic
        // `PendingApproval` when the journal did not record one. Human approvals exist ONLY when
        // an Explicit Agent or CEO explicitly submitted one via `ask.user` / `approval.escalate`.
        let runtime_status = if is_active {
            AgentRuntimeStatus::Busy
        } else if waiting_on_timer
            || is_queued
            || matches!(
                effective.status,
                TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
            )
        {
            AgentRuntimeStatus::Idle
        } else {
            AgentRuntimeStatus::Offline
        };
        let live_stats = self.resolve_task_live_stats(&effective);
        let (last_activity_at, stall_diagnosis) = self.compute_callchain_activity_and_stall_at(
            &effective,
            waiting_on_timer,
            DEFAULT_STALL_SUSPECT_SECS,
            chrono::Utc::now(),
        );
        let (has_live_subtasks, has_live_reviewer, is_paused) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut live_kids = false;
            let mut live_reviewer = false;
            for child in st.tasks.values().filter(|child| {
                !child.archived
                    && child.parent_task_id.as_deref() == Some(effective.task_id.as_str())
                    && matches!(
                        Self::effective_task_status_in_state(&st, child),
                        TaskStatus::Created
                            | TaskStatus::Queued
                            | TaskStatus::Running
                            | TaskStatus::Waiting
                            | TaskStatus::Blocked
                    )
            }) {
                live_kids = true;
                live_reviewer |= child.subagent_role == Some(ha_types::SubagentRole::Reviewer);
            }
            let paused = Self::is_task_inference_paused_in_state(&st, &effective);
            (live_kids, live_reviewer, paused)
        };
        let waiting_semantic_facts =
            ha_operators::status_projection_op::WaitingSemanticFacts {
                status: Some(effective.status),
                has_live_reviewer,
                has_live_child: has_live_subtasks,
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
        let semantic_stage = if waiting_on_timer {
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
        let engineering_delivery_blocked_reason = self.delivery_blocked_reason(&effective);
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
        ProjectedTask {
            snapshot: effective,
            runtime_status,
            semantic_stage,
            waiting_on_timer,
            live_stats,
            last_activity_at,
            stall_diagnosis,
            board_lane,
            available_operations,
            audit_advice,
        }
    }

    pub(crate) fn note_task_live_activity(&self, task_id: &str, step_label: Option<&str>) {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        entry.last_activity_at = Some(now);
        if let Some(lbl) = step_label.map(str::trim).filter(|s| !s.is_empty()) {
            entry.last_step_label = Some(lbl.chars().take(120).collect());
        }
    }

    pub(crate) fn note_task_live_endpoint(&self, task_id: &str, provider_id: &str, model: &str) {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        if !provider_id.trim().is_empty() {
            entry.provider_id = Some(provider_id.trim().to_string());
        }
        if !model.trim().is_empty() {
            entry.model = Some(model.trim().to_string());
            entry.last_step_label = Some(format!("等待模型推理（{}）", model.trim()));
        }
        entry.last_activity_at = Some(now);
    }

    pub(crate) fn note_task_live_tool_calls(&self, task_id: &str, count: u64) {
        if count == 0 {
            return;
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stats_map = self.task_live_stats.write().unwrap_or_else(|e| e.into_inner());
        let entry = stats_map.entry(task_id.to_string()).or_default();
        entry.tool_calls = entry.tool_calls.saturating_add(count);
        entry.last_activity_at = Some(now);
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

        // Walk live call-chain subtree under `snap.task_id` to find true latest activity & any stalled leaf.
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
                                Self::effective_task_status_in_state(&st, dep),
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
            let children: Vec<&TaskSnapshot> = st
                .tasks
                .values()
                .filter(|c| !c.archived && c.parent_task_id.as_deref() == Some(cur_id.as_str()))
                .collect();
            let mut has_live_child = false;
            for child in children {
                let child_eff = Self::effective_task_status_in_state(&st, child);
                let child_live = matches!(
                    child_eff,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                );
                if !child_live {
                    continue;
                }
                let child_timer_wait = !st.active.contains(&child.task_id)
                    && st
                        .pending_timers
                        .values()
                        .any(|tmr| tmr.task_id.as_deref() == Some(child.task_id.as_str()));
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
                    let leaf_eff = Self::effective_task_status_in_state(&st, leaf);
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

    fn resolve_task_live_stats(&self, snap: &TaskSnapshot) -> TaskLiveStats {
        let mut stats = self
            .task_live_stats
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&snap.task_id)
            .cloned()
            .unwrap_or_default();
        if stats.provider_id.is_none() || stats.model.is_none() {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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

    pub fn runtime_status(&self) -> Value {
        let tasks: Vec<ProjectedTask> = self
            .list_tasks(None)
            .into_iter()
            .map(|mut pt| {
                ha_operators::projection_op::compact_snapshot_for_list(&mut pt.snapshot);
                pt
            })
            .collect();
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
            "tasks": tasks,
        })
    }
    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let vis = ha_operators::fsm::lookup_scope_visibility(ConsoleAgentRole::from_agent_key(
            caller_agent_key,
        ));
        let caller_proj_id = ha_types::project_id_from_agent_key(caller_agent_key);
        let scoped_project_id = if vis.can_query_foreign_project_scope {
            project_id
        } else if !caller_proj_id.is_empty() {
            Some(caller_proj_id)
        } else {
            project_id
        };
        let tasks = self.list_tasks(scoped_project_id);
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
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_max = self.effective_max_concurrency().max(2);
        let global_free = global_max.saturating_sub(global_busy);
        let available_slots = global_free;
        let (mut running_count, mut queued_count, mut created_count, mut blocked_count, mut succeeded_count, mut stopped_count, mut failed_count) =
            (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        for t in &tasks {
            match t.snapshot.status {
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
                    "status": s.status,
                    "semanticStage": t.semantic_stage,
                    "runtimeStatus": t.runtime_status,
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
                        vis.can_see_foreign_projects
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
                if !vis.can_see_foreign_projects && projs.is_empty() {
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
                matches!(
                    t.snapshot.status,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created | TaskStatus::Waiting
                )
            })
            .take(16)
            .map(|t| {
                let s = &t.snapshot;
                json!({
                    "taskId": s.task_id,
                    "title": s.title,
                    "status": s.status,
                    "agentKey": s.agent_key,
                    "subagentRole": s.subagent_role,
                    "writeScope": s.write_scope,
                    "dependsOn": s.depends_on,
                    "dependencyRequirements": s.dependency_requirements,
                    "deliveryEventId": s.checkpoint.as_ref().map(|checkpoint| checkpoint.checkpoint_id.as_str()),
                    "deliveryVersion": s.delivery_version,
                    "editableInQueue": matches!(s.status, TaskStatus::Queued | TaskStatus::Created),
                })
            })
            .collect();
        json!({
            "scope": project_id.unwrap_or("global"),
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
        let scope = self.scope_status(caller_agent_key, project_id);
        let tasks = self.list_tasks(project_id);
        let raw_tickets = self.list_structured_tickets(project_id);
        let live_task_ids: HashSet<String> = tasks
            .iter()
            .filter(|t| {
                !t.snapshot.archived
                    && t.snapshot.stage != Some(TaskStage::Closed)
                    && t.snapshot.status.is_in_flight()
            })
            .map(|t| t.snapshot.task_id.clone())
            .collect();
        let tickets: Vec<Value> = raw_tickets
            .iter()
            .map(|t| self.project_ticket_with_ops(t, &live_task_ids))
            .collect();
        let approvals = self.list_pending_approvals_for_agent(Some(caller_agent_key));
        let mut lanes = serde_json::Map::new();
        let lane = |target_lane: ha_operators::fsm::BoardLane| -> Vec<Value> {
            tasks
                .iter()
                .filter(|t| t.board_lane == target_lane)
                .map(|t| {
                    json!({
                        "taskId": t.snapshot.task_id,
                        "ticketId": t.snapshot.ticket_id,
                        "title": t.snapshot.title,
                        "status": t.snapshot.status,
                        "boardLane": t.board_lane,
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
        lanes.insert("running".into(), json!(lane(ha_operators::fsm::BoardLane::Running)));
        lanes.insert("waiting".into(), json!(lane(ha_operators::fsm::BoardLane::Waiting)));
        lanes.insert("readyForReview".into(), json!(lane(ha_operators::fsm::BoardLane::ReadyForReview)));
        lanes.insert("completedRecent".into(), json!(lane(ha_operators::fsm::BoardLane::Completed).into_iter().take(12).collect::<Vec<_>>()));

        json!({
            "projectId": project_id,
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

    /// Idempotently appends a formal task conclusion summary (`isTaskConclusion: true`) into the
    /// user-facing Explicit/CEO session chat so the session ALWAYS advances forward when a live
    /// turn ends and the Live Zone clears.
    pub fn append_task_conclusion_chat(
        &self,
        content: &str,
        agent_key: &str,
        task_id: &str,
    ) {
        let trimmed = content.trim();
        if trimmed.is_empty() || agent_key.trim().is_empty() {
            return;
        }
        let history = self.read_chat_history(Some(agent_key));
        // A shared main task can conclude once per user request, across many reopens.
        let already_recorded = history.iter().rev()
            .take_while(|e| e.data.get("role").and_then(Value::as_str) != Some("user"))
            .any(|e| {
            let same_task = e.data.get("taskId").and_then(|v| v.as_str()) == Some(task_id);
            if !same_task {
                return false;
            }
            let is_conclusion = e
                .data
                .get("isTaskConclusion")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let same_assistant_body = e.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                && e.data
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(|c| c.trim() == trimmed)
                    .unwrap_or(false);
            is_conclusion || same_assistant_body
        });
        if already_recorded {
            return;
        }
        let mut m = BTreeMap::new();
        m.insert("role".into(), Value::String("assistant".to_string()));
        m.insert("content".into(), Value::String(trimmed.to_string()));
        m.insert("taskId".into(), Value::String(task_id.to_string()));
        m.insert("isTaskConclusion".into(), Value::Bool(true));
        let _ = self.store.append(&self.chat_path(Some(agent_key)), "chat.message", m);
        self.broadcast_update(
            "chat.message",
            json!({
                "role": "assistant",
                "agentKey": agent_key,
                "taskId": task_id,
                "isTaskConclusion": true
            }),
        );
    }

    pub fn read_chat_history(&self, agent_key: Option<&str>) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.chat_path(agent_key), 80, 512 * 1024)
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
    /// live `tasks`, `active` runtime status, and registered projects/agents.
    pub fn authoritative_status_projection(
        &self,
    ) -> ha_operators::status_projection_op::AuthoritativeStatusProjection {
        let tasks_version = self.tasks_version();
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut known_projects = std::collections::HashSet::new();
        let mut known_agents = std::collections::HashSet::new();
        for p in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            known_projects.insert(p.id.clone());
            for a in &p.agents {
                known_agents.insert(a.key.clone());
            }
        }
        let snaps: Vec<TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| !t.archived)
            .map(|t| {
                let mut cloned = t.clone();
                cloned.status = Self::effective_task_status_in_state(&st, t);
                cloned
            })
            .collect();
        ha_operators::status_projection_op::project_authoritative_status_snapshot_with_active(
            &snaps,
            &known_projects,
            &known_agents,
            &st.active,
            tasks_version,
        )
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
}
