mod checkpoint_mgmt;
mod escalation;
mod intake;
mod kernel_tool_dispatch;
mod memory;
mod task_archive;
mod turn_loop;
mod workspace;

use crate::workspace::load_or_init_workspaces;
use ha_config::KernelRuntimeConfig;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{
    task_acquire_lease_op, task_create_op, task_handoff_op, TaskCreateInput,
};
use ha_store::JsonlStore;
use ha_types::{
    AgentRuntimeStatus, ConsoleAgentRole, ImageAttachment, KernelError, ProjectConcurrencyConfig,
    SandboxMode, TaskSnapshot, TaskStage, TaskStatus,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    #[serde(flatten)]
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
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
    #[serde(default)]
    pub live_task_count: usize,
    #[serde(default = "default_true_bool")]
    pub high_concurrency: bool,
    #[serde(default = "default_proj_max")]
    pub max_concurrency: usize,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub id: String,
    pub name: String,
    pub cwd: String,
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

pub(crate) struct ActiveRun {
    pub(crate) run_id: String,
    pub(crate) abort_tx: watch::Sender<bool>,
    pub(crate) done_rx: watch::Receiver<bool>,
}

pub(crate) struct RuntimeState {
    pub(crate) tasks: HashMap<String, TaskSnapshot>,
    pub(crate) active_runs: HashMap<String, ActiveRun>,
    pub(crate) queue: VecDeque<String>,
    pub(crate) queued_set: HashSet<String>,
    pub(crate) project_overrides: HashMap<String, ProjectConcurrencyConfig>,
    pub(crate) workspaces: WorkspaceRegistry,
    pub(crate) sandbox_mode: SandboxMode,
    pub(crate) extra_allowed_paths: Vec<String>,
}

pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    pub(crate) client: Client,
    pub(crate) state: RwLock<RuntimeState>,
    event_tx: broadcast::Sender<Value>,
    started_at: Instant,
}

impl KernelRuntime {
    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        let store = JsonlStore::new(&config.data_root);
        let (event_tx, _) = broadcast::channel(512);
        let workspaces = load_or_init_workspaces(&config);
        let sandbox_mode = config.sandbox.mode;
        let extra_allowed_paths = config.sandbox.extra_allowed_paths.clone();
        let runtime = Arc::new(Self {
            config,
            store,
            client: Client::new(),
            state: RwLock::new(RuntimeState {
                tasks: HashMap::new(),
                active_runs: HashMap::new(),
                queue: VecDeque::new(),
                queued_set: HashSet::new(),
                project_overrides: HashMap::new(),
                workspaces,
                sandbox_mode,
                extra_allowed_paths,
            }),
            event_tx,
            started_at: Instant::now(),
        });
        runtime.load_and_recover(skip_recovery);
        if !skip_recovery {
            runtime.spawn_midnight_memory_consolidator();
        }
        runtime
    }

    pub(crate) fn read_state(&self) -> std::sync::RwLockReadGuard<'_, RuntimeState> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, RuntimeState> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Append a journal entry under per-file store lock (outside global RuntimeState lock)
    /// and apply it incrementally to the in-memory TaskSnapshot in O(1).
    pub(crate) fn append_and_apply(
        &self,
        task_id: &str,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<ha_types::JournalEntry, KernelError> {
        let entry = self
            .store
            .append(&self.store.journal_path(task_id), kind, data)?;
        let mut st = self.write_state();
        if let Some(snap) = st.tasks.get_mut(task_id) {
            ha_store::apply_journal_entry(snap, &entry);
        }
        Ok(entry)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    pub(crate) fn broadcast_update(&self, kind: &str, payload: Value) {
        let _ = self.event_tx.send(json!({ "kind": kind, "data": payload }));
    }

    /// Deterministic single-pass startup recovery (never double-recovers).
    fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        let task_ids = self.store.list_task_ids();
        let mut to_enqueue = Vec::new();
        for tid in task_ids {
            let Some(mut snap) = self.store.rebuild_task_snapshot(&tid) else {
                continue;
            };
            let needs_recovery = !skip_recovery
                && snap.stage != Some(TaskStage::Closed)
                && !snap.status.is_terminal()
                && snap.status != TaskStatus::Waiting
                && snap.status != TaskStatus::ReadyForReview
                && (snap.active_lease.is_some()
                    || matches!(snap.status, TaskStatus::Running | TaskStatus::Queued));
            if needs_recovery {
                let holder = snap
                    .current_owner
                    .clone()
                    .filter(|o| o != "user")
                    .or_else(|| snap.agent_key.clone())
                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                if let Ok(recovered) =
                    task_acquire_lease_op(&self.store, &tid, &holder, snap.owner_epoch, true)
                {
                    snap = recovered;
                    to_enqueue.push(tid.clone());
                }
            }
            self.write_state().tasks.insert(tid, snap);
        }
        {
            let mut st = self.write_state();
            for tid in to_enqueue {
                if st.queued_set.insert(tid.clone()) {
                    st.queue.push_back(tid);
                }
            }
        }
        if !skip_recovery && tokio::runtime::Handle::try_current().is_ok() {
            self.drain_queue();
        }
    }

    /// Framework-authoritative task projection: `active_runs` & `queued_set` override stale journal state.
    pub fn project_task(&self, snap: &TaskSnapshot) -> ProjectedTask {
        let st = self.read_state();
        self.project_task_with_state(&st, snap)
    }

    pub(crate) fn project_task_with_state(
        &self,
        st: &RuntimeState,
        snap: &TaskSnapshot,
    ) -> ProjectedTask {
        let is_active =
            st.active_runs.contains_key(&snap.task_id) && snap.status != TaskStatus::Waiting;
        let is_queued = st.queued_set.contains(&snap.task_id) && !is_active;
        let mut effective = snap.clone();
        if is_active {
            effective.status = TaskStatus::Running;
        } else if is_queued {
            effective.status = TaskStatus::Queued;
        } else if effective.status == TaskStatus::Running {
            effective.status = TaskStatus::Stopped;
        }
        if effective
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
        if effective.pending_approval.is_none()
            && matches!(effective.status, TaskStatus::Blocked | TaskStatus::Waiting)
        {
            let kind = if effective.status == TaskStatus::Blocked {
                ha_types::ApprovalKind::Permission
            } else {
                ha_types::ApprovalKind::Feedback
            };
            let req_by = effective
                .current_owner
                .clone()
                .or_else(|| effective.agent_key.clone())
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            let (chain, origin, approver, req_human) =
                self.build_escalation_chain_with_state(st, &effective, &req_by, &kind);
            let reason = effective
                .waiting_question
                .clone()
                .or_else(|| effective.error.as_ref().map(|e| e.message.clone()))
                .or_else(|| effective.checkpoint.as_ref().map(|c| c.summary.clone()))
                .unwrap_or_else(|| "任务受阻或等待反馈，请审批或补充信息".to_string());
            effective.pending_approval = Some(ha_types::PendingApproval {
                approval_id: format!("apr-{}", effective.task_id),
                kind,
                reason,
                requested_by: req_by,
                origin_initiator: origin,
                current_approver: approver,
                escalation_chain: chain,
                requires_human: req_human,
                created_at: effective.updated_at.clone(),
            });
        }
        let runtime_status = if is_active {
            AgentRuntimeStatus::Busy
        } else if is_queued
            || matches!(
                effective.status,
                TaskStatus::Waiting | TaskStatus::ReadyForReview | TaskStatus::Blocked
            )
        {
            AgentRuntimeStatus::Idle
        } else {
            AgentRuntimeStatus::Offline
        };
        let semantic_stage = to_semantic_stage(effective.status, effective.stage).to_string();
        ProjectedTask {
            snapshot: effective,
            runtime_status,
            semantic_stage,
        }
    }

    pub fn task_belongs_to_project(&self, task: &TaskSnapshot, project_id: &str) -> bool {
        let st = self.read_state();
        Self::task_belongs_to_project_with_state(&st, task, project_id)
    }

    pub(crate) fn task_belongs_to_project_with_state(
        st: &RuntimeState,
        task: &TaskSnapshot,
        project_id: &str,
    ) -> bool {
        if let Some(pid) = task.project_id.as_deref() {
            return pid == project_id;
        }
        let prefix = format!("{project_id}:");
        if task
            .agent_key
            .as_deref()
            .map(|k| k.starts_with(&prefix))
            .unwrap_or(false)
            || task
                .current_owner
                .as_deref()
                .map(|k| k.starts_with(&prefix))
                .unwrap_or(false)
        {
            return true;
        }
        let proj_cwd = st
            .workspaces
            .global_projects
            .iter()
            .chain(
                st.workspaces
                    .workspaces
                    .iter()
                    .flat_map(|w| w.projects.iter()),
            )
            .find(|p| p.id == project_id)
            .map(|p| p.cwd.as_str());
        if let Some(cwd) = proj_cwd {
            if !cwd.is_empty() && task.workspace_cwd.as_deref() == Some(cwd) {
                return true;
            }
        }
        false
    }

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_raw(project_id, false)
    }

    pub(crate) fn list_tasks_raw(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let st = self.read_state();
        let mut out: Vec<ProjectedTask> = st
            .tasks
            .values()
            .filter(|t| include_archived || !t.archived)
            .filter(|t| match project_id {
                None => true,
                Some(pid) => Self::task_belongs_to_project_with_state(&st, t, pid),
            })
            .map(|s| self.project_task_with_state(&st, s))
            .collect();
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    /// Agent-scoped task list (excludes archived tasks by default):
    /// - CEO (`<proj>:ceo`, e.g. `gp-mvp:ceo`): strictly scoped to CEO's own global project (`gp-mvp`),
    ///   parallel to workspace projects (cross-project aggregation lives in Global Dashboard `/api/dashboard`).
    /// - Project Explicit parent agent (`<proj>:explicit`): all tasks strictly belonging to `<proj>`.
    /// - Project Implicit / Memory agent (`<proj>:implicit` / `<proj>:memory`): only tasks in `<proj>` owned by that agent.
    pub fn list_tasks_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_for_agent_raw(agent_key, false)
    }

    pub(crate) fn list_tasks_for_agent_raw(
        &self,
        agent_key: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let Some(key) = agent_key.filter(|k| !k.trim().is_empty()) else {
            return self.list_tasks_raw(None, include_archived);
        };
        let role = ha_types::ConsoleAgentRole::from_agent_key(key);
        if matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
            return self.list_tasks_raw(Some(ha_types::project_id_from_agent_key(key)), include_archived);
        }
        if let Some((proj_id, _role)) = key.split_once(':') {
            return self
                .list_tasks_raw(Some(proj_id), include_archived)
                .into_iter()
                .filter(|t| {
                    t.snapshot.agent_key.as_deref() == Some(key)
                        || t.snapshot.current_owner.as_deref() == Some(key)
                })
                .collect();
        }
        self.list_tasks_raw(None, include_archived)
            .into_iter()
            .filter(|t| {
                t.snapshot.agent_key.as_deref() == Some(key)
                    || t.snapshot.current_owner.as_deref() == Some(key)
            })
            .collect()
    }

    pub fn get_task(&self, task_id: &str) -> Option<ProjectedTask> {
        let st = self.read_state();
        let snap = st.tasks.get(task_id)?;
        Some(self.project_task_with_state(&st, snap))
    }

    pub fn task_count(&self) -> usize {
        self.read_state()
            .tasks
            .values()
            .filter(|t| !t.archived)
            .count()
    }

    pub fn read_task_journal_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.store.journal_path(task_id), max_entries, 1024 * 1024)
    }

    pub fn read_task_trace_tail(
        &self,
        task_id: &str,
        max_entries: usize,
    ) -> Vec<ha_types::JournalEntry> {
        let mut entries =
            self.store
                .replay_tail(&self.store.trace_path(task_id), max_entries, 1024 * 1024);
        if entries.is_empty() {
            entries = self.read_task_journal_tail(task_id, max_entries);
        }
        entries
    }

    pub fn read_checkpoint_index_layers(
        &self,
        task_id: &str,
    ) -> Vec<ha_types::CheckpointIndexLayer> {
        self.store.get_checkpoint_index_layers(task_id)
    }

    pub fn list_allowed_paths(&self) -> Vec<String> {
        self.read_state().extra_allowed_paths.clone()
    }

    pub fn add_allowed_path(&self, raw_path: &str) -> Result<Vec<String>, KernelError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("path must not be empty".into()));
        }
        let mut st = self.write_state();
        if !st.extra_allowed_paths.iter().any(|p| p == trimmed) {
            st.extra_allowed_paths.push(trimmed.to_string());
        }
        Ok(st.extra_allowed_paths.clone())
    }

    pub fn send_agent_comm(
        &self,
        from_agent: &str,
        to_agent: &str,
        subject: &str,
        body: &str,
    ) -> Result<Value, KernelError> {
        let to = to_agent.trim();
        let msg = body.trim();
        if to.is_empty() || msg.is_empty() {
            return Err(KernelError::Invalid(
                "toAgentKey and body are required".into(),
            ));
        }
        let subj = if subject.trim().is_empty() {
            "控制台投递"
        } else {
            subject.trim()
        };
        self.append_chat(
            "system",
            &format!("[来自 {from_agent} · {subj}] {msg}"),
            Some(to),
            None,
            &[],
        );
        Ok(json!({ "ok": true, "from": from_agent, "to": to, "subject": subj }))
    }

    pub fn build_agent_debug_context(&self, key: &str, task_id: Option<&str>) -> Value {
        let tasks = self.list_tasks_for_agent(Some(key));
        let latest = task_id
            .and_then(|tid| self.get_task(tid))
            .or_else(|| tasks.first().cloned());
        let role = ha_types::ConsoleAgentRole::from_agent_key(key);
        let role_prompt = ha_config::role_system_prompt(role);
        let allowed = ha_config::default_allowed_tools(role);
        let tools: Vec<Value> = ha_operators::tool_ops::core_tool_definitions()
            .into_iter()
            .filter(|t| allowed.contains(&t.name.as_str()))
            .map(|t| json!({ "name": t.name, "description": t.description }))
            .collect();
        let ckpts = latest
            .as_ref()
            .map(|t| t.snapshot.checkpoints.clone())
            .unwrap_or_default();
        let ckpt_count = ckpts.len();
        let recent_reqs_raw =
            self.store
                .replay_tail(&self.agent_debug_trace_path(key), 8, 2 * 1024 * 1024);
        let sys_tokens = 256usize;
        let role_tokens = (role_prompt.len() / 4).max(32);
        let tools_tokens = tools.len() * 48;
        let ckpt_tokens: usize = ckpts.iter().map(|c| (c.summary.len() / 4).max(16)).sum();
        let live_turn_tokens = recent_reqs_raw
            .last()
            .and_then(|r| r.data.get("response"))
            .and_then(|resp| resp.get("usage"))
            .and_then(|u| u.get("inputTokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(0);
        let last_idx = recent_reqs_raw.len().saturating_sub(1);
        let recent_reqs: Vec<Value> = recent_reqs_raw
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                ha_operators::projection_op::compact_debug_request(entry, i == last_idx)
            })
            .collect();
        let compact_ckpts: Vec<_> = ckpts
            .iter()
            .rev()
            .take(3)
            .cloned()
            .map(ha_operators::projection_op::compact_checkpoint)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let window_tokens = self.config.context_window_tokens.max(1);
        let used_tokens = if live_turn_tokens > 0 {
            live_turn_tokens
        } else {
            sys_tokens + role_tokens + tools_tokens + ckpt_tokens
        };
        let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;

        let task_layers = json!([
            { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": 128, "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": "HumanAgent Rust Kernel" },
            { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
            { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools.len() * 64, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
            { "order": 4, "layer": "已提交 Checkpoints", "role": "checkpoints", "bytes": ckpt_tokens * 4, "summary": format!("{ckpt_count} checkpoints"), "content": format!("Committed checkpoints: {ckpt_count}") },
            { "order": 5, "layer": "当前活动轮次", "role": "live", "bytes": 64, "summary": latest.as_ref().map(|t| t.snapshot.title.clone()).unwrap_or_else(|| "空闲".into()), "content": latest.as_ref().map(|t| t.snapshot.directive.clone()).unwrap_or_default() },
        ]);
        json!({
            "agentKey": key,
            "requests": recent_reqs,
            "taskLayers": task_layers,
            "view": {
                "staticSections": {
                    "systemPrompt": "HumanAgent Rust Skeleton + Operators + Config Runtime",
                    "rolePrompt": role_prompt,
                    "agentsMd": [],
                    "skills": [],
                    "tools": tools,
                },
                "contextBudget": {
                    "windowTokens": window_tokens,
                    "usedTokens": used_tokens,
                    "usedPercent": used_percent,
                    "systemPromptTokens": sys_tokens,
                    "rolePromptTokens": role_tokens,
                    "agentsMdTokens": 0,
                    "skillsTokens": 0,
                    "toolsTokens": tools_tokens,
                    "checkpointsTotalTokens": ckpt_tokens,
                    "liveTurnTokens": live_turn_tokens,
                },
                "checkpoints": compact_ckpts,
                "failedAttempts": [],
                "liveTurn": [],
            }
        })
    }

    fn has_dependency_cycle(
        tasks: &HashMap<String, TaskSnapshot>,
        new_task_id: Option<&str>,
        depends_on: &[String],
    ) -> bool {
        if let Some(tid) = new_task_id {
            if depends_on.iter().any(|d| d == tid) {
                return true;
            }
            let mut visited = HashSet::new();
            let mut stack: Vec<&str> = depends_on.iter().map(String::as_str).collect();
            while let Some(cur) = stack.pop() {
                if cur == tid {
                    return true;
                }
                if !visited.insert(cur) {
                    continue;
                }
                if let Some(t) = tasks.get(cur) {
                    for dep in &t.depends_on {
                        stack.push(dep.as_str());
                    }
                }
            }
        }
        false
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<ProjectedTask, KernelError> {
        if !input.depends_on.is_empty() {
            let st = self.read_state();
            if Self::has_dependency_cycle(&st.tasks, input.task_id.as_deref(), &input.depends_on) {
                return Err(KernelError::Invalid(
                    "cyclic task dependency detected in dependsOn".into(),
                ));
            }
        }
        let snap = task_create_op(&self.store, input)?;
        let tid = snap.task_id.clone();
        self.write_state().tasks.insert(tid.clone(), snap);
        self.broadcast_update("task.created", json!({ "taskId": tid }));
        if auto_dispatch {
            self.enqueue(&tid)?;
        }
        Ok(self.get_task(&tid).unwrap())
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        {
            let st = self.read_state();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.active_runs.contains_key(task_id) || st.queued_set.contains(task_id) {
                return Ok(());
            }
        }
        // Perform disk I/O outside RuntimeState write lock.
        let entry = self
            .store
            .append(&self.store.journal_path(task_id), "task.queued", BTreeMap::new())?;
        {
            let mut st = self.write_state();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if let Some(snap) = st.tasks.get_mut(task_id) {
                ha_store::apply_journal_entry(snap, &entry);
            }
            if !st.active_runs.contains_key(task_id) && st.queued_set.insert(task_id.to_string()) {
                st.queue.push_back(task_id.to_string());
            }
        }
        self.drain_queue();
        Ok(())
    }

    pub async fn stop_task(&self, task_id: &str, reason: &str) -> Result<ProjectedTask, KernelError> {
        let active_handles = {
            let mut st = self.write_state();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.queued_set.remove(task_id) {
                st.queue.retain(|id| id != task_id);
            }
            st.active_runs
                .get(task_id)
                .map(|r| (r.abort_tx.clone(), r.done_rx.clone()))
        };
        if let Some((abort_tx, mut done_rx)) = active_handles {
            let _ = abort_tx.send(true);
            // Wait for the active run to exit and release its slot before committing stopped checkpoint.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !*done_rx.borrow() {
                    if done_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await;
        }
        let turn_count = self
            .read_state()
            .tasks
            .get(task_id)
            .map(|t| t.turn_count)
            .unwrap_or(0);
        commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "stopped".into(),
                summary: format!("stopped ({reason})"),
                turn_count,
                compressed: None,
                recovery_state: None,
            },
        )?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update("task.stopped", json!({ "taskId": task_id, "reason": reason }));
        Ok(self.get_task(task_id).unwrap())
    }

    /// Steers a running or stopped task to a corrected goal and immediately resumes execution.
    pub async fn steer_task(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<ProjectedTask, KernelError> {
        let _ = self.stop_task(task_id, "steered").await?;
        let mut upd = BTreeMap::new();
        upd.insert("directive".into(), Value::String(corrected_directive.to_string()));
        upd.insert(
            "progressNote".into(),
            Value::String(format!(
                "Steer 纠偏：{}",
                corrected_directive.chars().take(120).collect::<String>()
            )),
        );
        upd.insert("stage".into(), Value::String("executing".into()));
        self.append_and_apply(task_id, "task.updated", upd)?;

        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(corrected_directive.to_string()));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(&images) {
                inp.insert("images".into(), v);
            }
        }
        self.append_and_apply(task_id, "task.input", inp)?;

        let handoff_meta = self.read_state().tasks.get(task_id).map(|t| {
            (
                t.owner_epoch,
                t.agent_key
                    .clone()
                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.into()),
            )
        });
        if let Some((epoch, owner)) = handoff_meta {
            if let Ok(handed) = task_handoff_op(
                &self.store,
                task_id,
                "explicit",
                &owner,
                epoch,
                TaskStage::Executing,
                Some("steered"),
                Some(corrected_directive),
            ) {
                self.write_state().tasks.insert(task_id.to_string(), handed);
            }
        }
        self.enqueue(task_id)?;
        Ok(self.get_task(task_id).unwrap())
    }

    /// DAG `depends_on` + two-level (global & per-project) concurrency scheduler.
    /// Escalates downstream tasks immediately if an upstream dependency failed, stopped, or was deleted.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        loop {
            let mut dead_deps: Vec<(String, String, String)> = Vec::new();
            let next_dispatch = {
                let mut st = self.write_state();

                // First prune and collect any queued tasks whose upstream dependencies can never succeed.
                let mut dead_indices = Vec::new();
                for (idx, tid) in st.queue.iter().enumerate() {
                    let Some(snap) = st.tasks.get(tid) else {
                        dead_indices.push(idx);
                        continue;
                    };
                    for dep_id in &snap.depends_on {
                        let bad_reason = match st.tasks.get(dep_id) {
                            None => Some(format!("前置依赖任务 {dep_id} 不存在或已被删除")),
                            Some(d) if matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped) => {
                                Some(format!("前置依赖任务 {dep_id} 已终止 ({:?})，无法继续执行", d.status))
                            }
                            _ => None,
                        };
                        if let Some(reason) = bad_reason {
                            let owner = snap
                                .current_owner
                                .clone()
                                .or_else(|| snap.agent_key.clone())
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                            dead_deps.push((tid.clone(), reason, owner));
                            dead_indices.push(idx);
                            break;
                        }
                    }
                }
                for idx in dead_indices.into_iter().rev() {
                    if let Some(tid) = st.queue.remove(idx) {
                        st.queued_set.remove(&tid);
                    }
                }

                if st.active_runs.len() >= self.config.max_concurrent_tasks || st.queue.is_empty() {
                    None
                } else {
                    let mut chosen_idx = None;
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| d.status == TaskStatus::Succeeded)
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        if let Some(pid) = snap.project_id.as_deref() {
                            let proj_limit = self
                                .config
                                .project_concurrency
                                .get(pid)
                                .map(|c| c.max_concurrency)
                                .or_else(|| st.project_overrides.get(pid).map(|c| c.max_concurrency))
                                .unwrap_or(self.config.default_project_max_concurrency)
                                .clamp(1, self.config.max_concurrent_tasks);
                            let proj_busy = st
                                .active_runs
                                .keys()
                                .filter(|aid| {
                                    st.tasks
                                        .get(*aid)
                                        .and_then(|t| t.project_id.as_deref())
                                        == Some(pid)
                                })
                                .count();
                            if proj_busy >= proj_limit {
                                continue;
                            }
                        }
                        chosen_idx = Some(idx);
                        break;
                    }
                    chosen_idx.and_then(|i| {
                        let tid = st.queue.remove(i)?;
                        st.queued_set.remove(&tid);
                        let run_id = format!("run-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                        let (abort_tx, abort_rx) = watch::channel(false);
                        let (done_tx, done_rx) = watch::channel(false);
                        st.active_runs.insert(
                            tid.clone(),
                            ActiveRun {
                                run_id: run_id.clone(),
                                abort_tx,
                                done_rx,
                            },
                        );
                        Some((tid, run_id, abort_rx, done_tx))
                    })
                }
            };

            for (tid, reason, owner) in dead_deps {
                let _ = self.escalate_task_blocked(
                    &tid,
                    ha_types::ApprovalKind::Permission,
                    &reason,
                    &owner,
                );
            }

            let Some((tid, run_id, abort_rx, done_tx)) = next_dispatch else {
                break;
            };
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                rt.run_task_guarded(&tid, &run_id, abort_rx, done_tx).await;
            });
        }
    }

    pub fn liveness_status(&self) -> Value {
        let st = self.read_state();
        json!({
            "ok": true,
            "engine": "rust",
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "activeCount": st.active_runs.len(),
            "queuedCount": st.queue.len(),
            "maxConcurrent": self.config.max_concurrent_tasks,
            "maxConcurrentTasks": self.config.max_concurrent_tasks,
            "contextWindowTokens": self.config.context_window_tokens,
            "sandboxMode": st.sandbox_mode,
        })
    }

    pub fn runtime_status(&self) -> Value {
        let mut base = self.liveness_status();
        let tasks = self.list_tasks(None);
        if let Some(obj) = base.as_object_mut() {
            obj.insert("tasks".into(), json!(tasks));
        }
        base
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let st = self.read_state();
        let global_busy = st.active_runs.len();
        let project_busy = tasks
            .iter()
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
        let proj_meta = project_id.and_then(|pid| {
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .find(|p| p.id == pid)
                .map(|p| json!({ "id": p.id, "name": p.name, "cwd": p.cwd }))
        });
        let blocked_count = tasks
            .iter()
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Blocked | TaskStatus::Waiting))
            .count();
        let succeeded_count = tasks
            .iter()
            .filter(|t| t.snapshot.status == TaskStatus::Succeeded)
            .count();
        let failed_count = tasks
            .iter()
            .filter(|t| t.snapshot.status == TaskStatus::Failed)
            .count();
        let active_count = tasks
            .iter()
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created))
            .count();
        json!({
            "scope": project_id.unwrap_or("global"),
            "callerAgentKey": caller_agent_key,
            "project": proj_meta,
            "stats": {
                "total": tasks.len(),
                "succeeded": succeeded_count,
                "blocked": blocked_count,
                "failed": failed_count,
                "activeAgents": active_count,
            },
            "tasksSummary": {
                "total": tasks.len(),
                "running": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Running).count(),
                "queued": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Queued).count(),
                "succeeded": succeeded_count,
                "blocked": blocked_count,
                "stopped": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Stopped).count(),
                "failed": failed_count,
            },
            "tasks": tasks,
            "resources": {
                "globalMaxConcurrency": self.config.max_concurrent_tasks,
                "projectMaxConcurrency": proj_cfg.max_concurrency,
                "highConcurrency": proj_cfg.high_concurrency,
                "globalBusyCount": global_busy,
                "projectBusyCount": project_busy,
                "availableSlots": available_slots,
            },
            "contextWindowTokens": self.config.context_window_tokens,
        })
    }
}

fn to_semantic_stage(status: TaskStatus, stage: Option<TaskStage>) -> &'static str {
    if status == TaskStatus::ReadyForReview || stage == Some(TaskStage::ReadyForReview) {
        return "待创建者验收";
    }
    match status {
        TaskStatus::Created | TaskStatus::Queued => "已派发待执行",
        TaskStatus::Running => "执行中",
        TaskStatus::Waiting => "等待补充信息",
        TaskStatus::Blocked => "受阻待协调",
        TaskStatus::Stopped => "已收拢停止",
        TaskStatus::Succeeded => "已完成",
        TaskStatus::Failed => "执行失败",
        TaskStatus::ReadyForReview => "待创建者验收",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn executes_dag_depends_on_in_order_and_reports_framework_status() {
        let dir = std::env::temp_dir().join(format!("ha-rt-test-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let t1 = rt
            .create_task(
                TaskCreateInput {
                    title: "step-1".into(),
                    directive: "first".into(),
                    project_id: Some("p1".into()),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let t2 = rt
            .create_task(
                TaskCreateInput {
                    title: "step-2".into(),
                    directive: "second".into(),
                    project_id: Some("p1".into()),
                    depends_on: vec![t1.snapshot.task_id.clone()],
                    ..Default::default()
                },
                true,
            )
            .unwrap();

        for _ in 0..40 {
            if rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.status == TaskStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(rt.get_task(&t1.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Succeeded);
        assert_eq!(rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Succeeded);
        let scope = rt.scope_status("p1:explicit", Some("p1"));
        assert_eq!(scope["contextWindowTokens"], 262_144);
        assert_eq!(scope["resources"]["highConcurrency"], true);
        assert_eq!(scope["resources"]["projectMaxConcurrency"], 8);

        // Project isolation + owner invariant check
        let t_other = rt
            .create_task(
                TaskCreateInput {
                    title: "other-project-task".into(),
                    directive: "other".into(),
                    project_id: Some("p2".into()),
                    agent_key: Some("p2:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        assert_eq!(t_other.snapshot.current_owner.as_deref(), Some("p2:implicit"));
        let p1_explicit = rt.list_tasks_for_agent(Some("p1:explicit"));
        assert!(p1_explicit.iter().all(|t| t.snapshot.project_id.as_deref() == Some("p1")));
        assert!(!p1_explicit.iter().any(|t| t.snapshot.task_id == t_other.snapshot.task_id));
        let p2_implicit = rt.list_tasks_for_agent(Some("p2:implicit"));
        assert_eq!(p2_implicit.len(), 1);
        assert_eq!(p2_implicit[0].snapshot.task_id, t_other.snapshot.task_id);
        // CEO (`gp-mvp:ceo`) own list is strictly isolated from other projects (p1/p2);
        // Global Dashboard (`list_tasks(None)`) aggregates across all projects.
        let ceo_own = rt.list_tasks_for_agent(Some("gp-mvp:ceo"));
        assert!(!ceo_own.iter().any(|t| t.snapshot.project_id.as_deref() == Some("p1")));
        assert!(!ceo_own.iter().any(|t| t.snapshot.project_id.as_deref() == Some("p2")));
        let global_all = rt.list_tasks(None);
        assert_eq!(global_all.len(), 3);

        // Escalation & Approval lifecycle: CEO-initiated child blocked -> escalates to CEO -> approve succeeds; reject fails & closes
        let ceo_root = rt
            .create_task(
                TaskCreateInput {
                    title: "ceo-root".into(),
                    directive: "orchestrate".into(),
                    project_id: Some("p2".into()),
                    creator_id: Some("gp-mvp:ceo".into()),
                    agent_key: Some("p2:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let blocked = rt
            .escalate_task_blocked(
                &ceo_root.snapshot.task_id,
                ha_types::ApprovalKind::Permission,
                "需要访问工作区外路径",
                "p2:implicit",
            )
            .unwrap();
        assert_eq!(blocked.snapshot.status, TaskStatus::Blocked);
        let ap = blocked.snapshot.pending_approval.as_ref().unwrap();
        assert_eq!(ap.origin_initiator, "gp-mvp:ceo");
        assert_eq!(ap.current_approver, "gp-mvp:ceo");
        assert!(ap.requires_human);
        assert!(rt
            .list_pending_approvals_for_agent(Some("gp-mvp:ceo"))
            .iter()
            .any(|t| t.snapshot.task_id == ceo_root.snapshot.task_id));

        // Rejecting an approval MUST mark task Failed and Closed
        let rejected = rt
            .resolve_task_approval(
                &ceo_root.snapshot.task_id,
                "reject",
                "human",
                Some("不允许跨目录写入"),
            )
            .await
            .unwrap();
        assert_eq!(rejected.snapshot.status, TaskStatus::Failed);
        assert_eq!(rejected.snapshot.stage, Some(TaskStage::Closed));
        assert!(rejected.snapshot.pending_approval.is_none());
        assert!(rejected.snapshot.active_lease.is_none());

        // Approving a blocked task resumes & succeeds on the same taskId
        let approve_task = rt
            .create_task(
                TaskCreateInput {
                    title: "need-approval".into(),
                    directive: "run [block]".into(),
                    project_id: Some("p2".into()),
                    creator_id: Some("p2:explicit".into()),
                    agent_key: Some("p2:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let _ = rt
            .escalate_task_blocked(
                &approve_task.snapshot.task_id,
                ha_types::ApprovalKind::Permission,
                "需要执行权限",
                "p2:implicit",
            )
            .unwrap();
        let approved = rt
            .resolve_task_approval(
                &approve_task.snapshot.task_id,
                "approve",
                "p2:explicit",
                Some("同意执行"),
            )
            .await
            .unwrap();
        assert_eq!(approved.snapshot.status, TaskStatus::Succeeded);
        assert_eq!(approved.snapshot.task_id, approve_task.snapshot.task_id);

        // Archive hides task from default list; search finds it; unarchive restores it
        let archived = rt.set_task_archived(&approve_task.snapshot.task_id, true).unwrap();
        assert!(archived.snapshot.archived);
        assert!(!rt.list_tasks(None).iter().any(|t| t.snapshot.task_id == approve_task.snapshot.task_id));
        let found = rt.search_archived_tasks("need-approval", Some("p2:explicit"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].snapshot.task_id, approve_task.snapshot.task_id);
        let restored = rt.set_task_archived(&approve_task.snapshot.task_id, false).unwrap();
        assert!(!restored.snapshot.archived);
        assert!(rt.list_tasks(None).iter().any(|t| t.snapshot.task_id == approve_task.snapshot.task_id));

        // Plan steps checklist: supports done/in_progress/pending, tracks edits (previous_title), and retains removed steps as Removed
        let _ = rt
            .update_task_plan_steps(
                &approve_task.snapshot.task_id,
                vec![
                    ha_types::PlanStep {
                        id: "s1".into(),
                        title: "Analyze requirements".into(),
                        status: ha_types::PlanStepStatus::Done,
                        previous_title: None,
                    },
                    ha_types::PlanStep {
                        id: "s2".into(),
                        title: "Old step to drop".into(),
                        status: ha_types::PlanStepStatus::Pending,
                        previous_title: None,
                    },
                    ha_types::PlanStep {
                        id: "s3".into(),
                        title: "Original step title".into(),
                        status: ha_types::PlanStepStatus::InProgress,
                        previous_title: None,
                    },
                ],
            )
            .unwrap();
        let updated_plan = rt
            .update_task_plan_steps(
                &approve_task.snapshot.task_id,
                vec![
                    ha_types::PlanStep {
                        id: "s1".into(),
                        title: "Analyze requirements".into(),
                        status: ha_types::PlanStepStatus::Done,
                        previous_title: None,
                    },
                    ha_types::PlanStep {
                        id: "s3".into(),
                        title: "Edited step title".into(),
                        status: ha_types::PlanStepStatus::InProgress,
                        previous_title: None,
                    },
                ],
            )
            .unwrap();
        let steps = &updated_plan.snapshot.plan_steps;
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].title, "Edited step title");
        assert_eq!(steps[1].previous_title.as_deref(), Some("Original step title"));
        assert_eq!(steps[2].id, "s2");
        assert_eq!(steps[2].status, ha_types::PlanStepStatus::Removed);

        // Two-layer memory lifecycle: scan -> read as [未审批] -> approve writes file as [已审批] -> remove deletes from memory & file -> unrelated request evicts memorized checkpoint
        let mem = rt
            .scan_completed_task_for_memory(&approve_task.snapshot.task_id)
            .expect("completed task must produce pending memory");
        assert!(!mem.approved);
        let ctx_unapproved = rt.build_memory_context_prompt(Some("p2"));
        assert!(ctx_unapproved.contains("[未审批]"));
        assert!(ctx_unapproved.contains("need-approval"));

        assert!(rt.resolve_pending_memory(&mem.id, true));
        let ctx_approved = rt.build_memory_context_prompt(Some("p2"));
        assert!(ctx_approved.contains("[已审批]"));
        let target_md = std::fs::read_to_string(&mem.target_file).unwrap_or_default();
        assert!(target_md.contains(&mem.id));

        assert!(rt.resolve_pending_memory(&mem.id, false));
        let ctx_removed = rt.build_memory_context_prompt(Some("p2"));
        assert!(!ctx_removed.contains("need-approval"));
        let target_md_after = std::fs::read_to_string(&mem.target_file).unwrap_or_default();
        assert!(!target_md_after.contains(&mem.id));

        let evicted = rt.evict_memorized_checkpoints_if_unrelated("p2:explicit", "帮我写一个全新模块");
        assert!(evicted.contains(&approve_task.snapshot.task_id));

        // Memory Agent prompt, read-only audit tool boundaries, and 00:00 daily consolidation
        let mem_prompt = ha_config::role_system_prompt(ha_types::ConsoleAgentRole::Memory);
        assert!(mem_prompt.contains("00:00"));
        assert!(mem_prompt.contains("memory.propose_approval"));
        assert!(mem_prompt.contains("comm.send"));
        let mem_tools = ha_config::default_allowed_tools(ha_types::ConsoleAgentRole::Memory);
        assert!(mem_tools.contains(&"file.read"));
        assert!(mem_tools.contains(&"code.query"));
        assert!(mem_tools.contains(&"task.inspect"));
        assert!(mem_tools.contains(&"memory.propose_approval"));
        assert!(mem_tools.contains(&"comm.send"));
        assert!(!mem_tools.contains(&"file.write"));
        assert!(!mem_tools.contains(&"shell"));
        let daily = rt.run_daily_midnight_consolidation().expect("daily summary must be generated");
        assert_eq!(daily.scope, ha_types::MemoryTargetScope::GlobalMemory);
        assert!(!daily.approved);

        // 3-layer Checkpoint (title/summary/detail/createdAt), edit, search, dry-run preview, and prune
        let t_with_ckpt = rt.get_task(&approve_task.snapshot.task_id).unwrap();
        let ckpt0 = t_with_ckpt.snapshot.checkpoints.first().expect("must have checkpoint");
        assert!(!ckpt0.title.is_empty());
        assert!(!ckpt0.summary.is_empty());
        assert!(!ckpt0.detail.is_empty());
        assert!(!ckpt0.created_at.is_empty());

        let edited = rt
            .edit_checkpoint(
                &approve_task.snapshot.task_id,
                &ckpt0.checkpoint_id,
                Some("精炼标题：完成权限审批与交付"),
                Some("目标：验证审批；过程：通过审批；结果：成功"),
                Some("完整详情文本证据"),
            )
            .unwrap();
        let ed_ckpt = edited.snapshot.checkpoints.iter().find(|c| c.checkpoint_id == ckpt0.checkpoint_id).unwrap();
        assert_eq!(ed_ckpt.title, "精炼标题：完成权限审批与交付");
        assert!(rt.build_task_checkpoints_context(&edited.snapshot).contains("精炼标题：完成权限审批与交付"));

        let searched = rt.search_checkpoints(Some("p2:explicit"), Some("精炼标题"), None, None, false);
        assert_eq!(searched.len(), 1);
        let dry = rt.prune_checkpoints(Some("p2:explicit"), &[], Some("精炼标题"), None, None, true);
        assert_eq!(dry["matchedCount"], 1);
        let pruned = rt.prune_checkpoints(Some("p2:explicit"), &[], Some("精炼标题"), None, None, false);
        assert_eq!(pruned["removedCount"], 1);
        let after_prune = rt.get_task(&approve_task.snapshot.task_id).unwrap();
        assert!(!after_prune.snapshot.checkpoints.iter().any(|c| c.checkpoint_id == ckpt0.checkpoint_id));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_rust_ontology_invariants() {
        use ha_types::{
            default_explicit_agent_for_project, display_name_for_agent_key, is_global_project,
            ConsoleAgentRole, TaskStatus, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
        };

        // 1. TaskStatus is_live vs is_terminal mutual exclusion & completeness
        let all_statuses = [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ];
        for st in all_statuses {
            assert_ne!(
                st.is_live(),
                st.is_terminal(),
                "TaskStatus {st:?} must be either live or terminal, never both or neither"
            );
        }

        // 2. Global project & role identity invariants
        assert!(is_global_project(DEFAULT_GLOBAL_PROJECT_ID));
        assert!(!is_global_project("routecodex"));
        assert_eq!(
            default_explicit_agent_for_project(DEFAULT_GLOBAL_PROJECT_ID),
            DEFAULT_CEO_AGENT_KEY
        );
        assert_eq!(default_explicit_agent_for_project("routecodex"), "routecodex:explicit");
        assert_eq!(ConsoleAgentRole::from_agent_key(DEFAULT_CEO_AGENT_KEY), ConsoleAgentRole::Ceo);
        assert_eq!(ConsoleAgentRole::from_agent_key("p1:implicit"), ConsoleAgentRole::Implicit);
        assert_eq!(ConsoleAgentRole::from_agent_key("p1:memory"), ConsoleAgentRole::Memory);
        assert_eq!(ConsoleAgentRole::from_agent_key("p1:explicit"), ConsoleAgentRole::Explicit);
        assert_eq!(display_name_for_agent_key(DEFAULT_CEO_AGENT_KEY), "CEO");
        assert_eq!(display_name_for_agent_key("p1:implicit"), "隐式编排 Agent");

        // 3. Explicit/Implicit/Memory tool boundaries
        let mem_tools = ha_config::default_allowed_tools(ConsoleAgentRole::Memory);
        assert!(!mem_tools.contains(&"file.write"));
        assert!(!mem_tools.contains(&"shell"));
        assert!(mem_tools.contains(&"memory.propose_approval"));
        assert!(mem_tools.contains(&"comm.send"));
    }

    #[tokio::test]
    async fn escalates_downstream_on_failed_dependency_rejects_cycles_and_isolates_waiting_chat() {
        let dir = std::env::temp_dir().join(format!("ha-rt-p0-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        // 1. Self-cycle rejected at create_task
        let cyc = rt.create_task(
            TaskCreateInput {
                task_id: Some("t-self".into()),
                title: "self".into(),
                directive: "self".into(),
                depends_on: vec!["t-self".into()],
                ..Default::default()
            },
            false,
        );
        assert!(cyc.is_err(), "cyclic depends_on must be rejected");

        // 2. Upstream failed dependency must escalate downstream to Blocked instead of starving in queue
        let upstream = rt
            .create_task(
                TaskCreateInput {
                    title: "upstream".into(),
                    directive: "run [block]".into(),
                    project_id: Some("p1".into()),
                    creator_id: Some("p1:explicit".into()),
                    agent_key: Some("p1:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let _ = rt
            .escalate_task_blocked(&upstream.snapshot.task_id, ha_types::ApprovalKind::Permission, "deny", "p1:implicit")
            .unwrap();
        let _ = rt
            .resolve_task_approval(&upstream.snapshot.task_id, "reject", "human", Some("no"))
            .await
            .unwrap();
        let downstream = rt
            .create_task(
                TaskCreateInput {
                    title: "downstream".into(),
                    directive: "after upstream".into(),
                    project_id: Some("p1".into()),
                    creator_id: Some("p1:explicit".into()),
                    agent_key: Some("p1:implicit".into()),
                    depends_on: vec![upstream.snapshot.task_id.clone()],
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let ds_after = rt.get_task(&downstream.snapshot.task_id).unwrap();
        assert_eq!(ds_after.snapshot.status, TaskStatus::Blocked);
        assert!(ds_after.snapshot.pending_approval.is_some());

        // 3. Cross-project Waiting task must NOT be hijacked by another project's receive_chat
        let p1_wait = rt
            .create_task(
                TaskCreateInput {
                    title: "p1-wait".into(),
                    directive: "ask [ask]".into(),
                    project_id: Some("p1".into()),
                    creator_id: Some("p1:explicit".into()),
                    agent_key: Some("p1:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let _ = rt
            .escalate_task_blocked(&p1_wait.snapshot.task_id, ha_types::ApprovalKind::Feedback, "need input", "p1:implicit")
            .unwrap();
        assert_eq!(rt.get_task(&p1_wait.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Waiting);

        let p2_res = rt
            .receive_chat("hello?", Some("p2:explicit"), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(p2_res["decision"]["kind"], "answer");
        // p1_wait must still be Waiting (not hijacked by p2:explicit)
        assert_eq!(rt.get_task(&p1_wait.snapshot.task_id).unwrap().snapshot.status, TaskStatus::Waiting);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
