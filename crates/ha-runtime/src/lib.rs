use ha_config::KernelRuntimeConfig;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{
    task_acquire_lease_op, task_close_op, task_create_op, task_handoff_op, TaskCreateInput,
};
use ha_operators::tool_ops::{run_tool_operator, ToolContext};
use ha_store::JsonlStore;
use ha_types::{
    AgentRuntimeStatus, CompressedCheckpoint, ImageAttachment, KernelError, MessageRole,
    ModelEvent, ModelMessage, ModelRequest, ProjectConcurrencyConfig, TaskSnapshot, TaskStage,
    TaskStatus, ToolCall,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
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

struct RuntimeState {
    tasks: HashMap<String, TaskSnapshot>,
    active: HashSet<String>,
    queue: VecDeque<String>,
    abort_txs: HashMap<String, watch::Sender<bool>>,
    project_overrides: HashMap<String, ProjectConcurrencyConfig>,
}

pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    client: Client,
    state: RwLock<RuntimeState>,
    event_tx: broadcast::Sender<Value>,
    started_at: Instant,
}

impl KernelRuntime {
    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        let store = JsonlStore::new(&config.data_root);
        let (event_tx, _) = broadcast::channel(512);
        let runtime = Arc::new(Self {
            config,
            store,
            client: Client::new(),
            state: RwLock::new(RuntimeState {
                tasks: HashMap::new(),
                active: HashSet::new(),
                queue: VecDeque::new(),
                abort_txs: HashMap::new(),
                project_overrides: HashMap::new(),
            }),
            event_tx,
            started_at: Instant::now(),
        });
        runtime.load_and_recover(skip_recovery);
        runtime
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    fn broadcast_update(&self, kind: &str, payload: Value) {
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
                    .unwrap_or_else(|| "gp-mvp:ceo".to_string());
                if let Ok(recovered) =
                    task_acquire_lease_op(&self.store, &tid, &holder, snap.owner_epoch, true)
                {
                    snap = recovered;
                    to_enqueue.push(tid.clone());
                }
            }
            self.state.write().unwrap().tasks.insert(tid, snap);
        }
        for tid in to_enqueue {
            self.state.write().unwrap().queue.push_back(tid);
        }
        if !skip_recovery && tokio::runtime::Handle::try_current().is_ok() {
            self.drain_queue();
        }
    }

    pub fn get_project_concurrency(&self, project_id: Option<&str>) -> ProjectConcurrencyConfig {
        let global_max = self.config.max_concurrent_tasks.max(1);
        if let Some(pid) = project_id {
            if let Some(ov) = self.state.read().unwrap().project_overrides.get(pid) {
                return ProjectConcurrencyConfig {
                    high_concurrency: ov.high_concurrency,
                    max_concurrency: ov.max_concurrency.clamp(1, global_max),
                };
            }
            if let Some(cfg) = self.config.project_concurrency.get(pid) {
                return ProjectConcurrencyConfig {
                    high_concurrency: cfg.high_concurrency,
                    max_concurrency: cfg.max_concurrency.clamp(1, global_max),
                };
            }
        }
        ProjectConcurrencyConfig {
            high_concurrency: self.config.default_project_high_concurrency,
            max_concurrency: self.config.default_project_max_concurrency.clamp(1, global_max),
        }
    }

    pub fn set_project_concurrency(
        &self,
        project_id: &str,
        high_concurrency: Option<bool>,
        max_concurrency: Option<usize>,
    ) -> ProjectConcurrencyConfig {
        let mut cur = self.get_project_concurrency(Some(project_id));
        if let Some(h) = high_concurrency {
            cur.high_concurrency = h;
        }
        if let Some(m) = max_concurrency {
            cur.max_concurrency = m.clamp(1, self.config.max_concurrent_tasks.max(1));
        }
        self.state
            .write()
            .unwrap()
            .project_overrides
            .insert(project_id.to_string(), cur.clone());
        cur
    }

    /// Framework-authoritative task projection: `active` & `queue` override any stale journal state.
    pub fn project_task(&self, snap: &TaskSnapshot) -> ProjectedTask {
        let st = self.state.read().unwrap();
        let is_active = st.active.contains(&snap.task_id) && snap.status != TaskStatus::Waiting;
        let is_queued = st.queue.iter().any(|id| id == &snap.task_id) && !is_active;
        let mut effective = snap.clone();
        if is_active {
            effective.status = TaskStatus::Running;
        } else if is_queued {
            effective.status = TaskStatus::Queued;
        } else if effective.status == TaskStatus::Running {
            effective.status = TaskStatus::Stopped;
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

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = self
            .state
            .read()
            .unwrap()
            .tasks
            .values()
            .filter(|t| project_id.is_none() || t.project_id.as_deref() == project_id)
            .cloned()
            .collect();
        let mut out: Vec<ProjectedTask> = snaps.iter().map(|s| self.project_task(s)).collect();
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    pub fn get_task(&self, task_id: &str) -> Option<ProjectedTask> {
        let snap = self.state.read().unwrap().tasks.get(task_id).cloned()?;
        Some(self.project_task(&snap))
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = task_create_op(&self.store, input)?;
        let tid = snap.task_id.clone();
        self.state.write().unwrap().tasks.insert(tid.clone(), snap.clone());
        self.broadcast_update("task.created", json!({ "taskId": tid }));
        if auto_dispatch {
            self.enqueue(&tid)?;
        }
        Ok(self.get_task(&tid).unwrap())
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        {
            let mut st = self.state.write().unwrap();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.active.contains(task_id) || st.queue.iter().any(|id| id == task_id) {
                return Ok(());
            }
            let _ = self.store.append(&self.store.journal_path(task_id), "task.queued", BTreeMap::new());
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                st.tasks.insert(task_id.to_string(), rebuilt);
            }
            st.queue.push_back(task_id.to_string());
        }
        self.drain_queue();
        Ok(())
    }

    pub async fn stop_task(&self, task_id: &str, reason: &str) -> Result<ProjectedTask, KernelError> {
        let tx_opt = {
            let mut st = self.state.write().unwrap();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            st.queue.retain(|id| id != task_id);
            st.active.remove(task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(true);
        }
        let turn_count = self
            .state
            .read()
            .unwrap()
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
            self.state.write().unwrap().tasks.insert(task_id.to_string(), rebuilt);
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
        upd.insert("progressNote".into(), Value::String(format!("Steer 纠偏：{}", corrected_directive.chars().take(120).collect::<String>())));
        upd.insert("stage".into(), Value::String("executing".into()));
        self.store.append(&self.store.journal_path(task_id), "task.updated", upd)?;

        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(corrected_directive.to_string()));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(&images) {
                inp.insert("images".into(), v);
            }
        }
        self.store.append(&self.store.journal_path(task_id), "task.input", inp)?;

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let epoch = rebuilt.owner_epoch;
            let owner = rebuilt.agent_key.clone().unwrap_or_else(|| "gp-mvp:ceo".into());
            let _ = task_handoff_op(
                &self.store,
                task_id,
                "explicit",
                &owner,
                epoch,
                TaskStage::Executing,
                Some("steered"),
                Some(corrected_directive),
            );
            if let Some(r2) = self.store.rebuild_task_snapshot(task_id) {
                self.state.write().unwrap().tasks.insert(task_id.to_string(), r2);
            }
        }
        self.enqueue(task_id)?;
        Ok(self.get_task(task_id).unwrap())
    }

    /// DAG `depends_on` + two-level (global & per-project) concurrency scheduler.
    fn drain_queue(self: &Arc<Self>) {
        loop {
            let next_task_id = {
                let mut st = self.state.write().unwrap();
                if st.active.len() >= self.config.max_concurrent_tasks || st.queue.is_empty() {
                    None
                } else {
                    let mut chosen_idx = None;
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else { continue };
                        // DAG depends_on check
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| d.status == TaskStatus::Succeeded)
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        // Per-project max_concurrency check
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
                                .active
                                .iter()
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
                        st.active.insert(tid.clone());
                        Some(tid)
                    })
                }
            };
            let Some(tid) = next_task_id else { break };
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                rt.run_task(&tid).await;
                rt.drain_queue();
            });
        }
    }

    async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, abort_rx) = watch::channel(false);
        let snap = {
            let mut st = self.state.write().unwrap();
            st.abort_txs.insert(task_id.to_string(), abort_tx);
            match st.tasks.get(task_id).cloned() {
                Some(s) => s,
                None => return,
            }
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| "gp-mvp:ceo".into());
        if let Ok(leased) = task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self.store.append(&self.store.journal_path(task_id), "task.started", {
            let mut m = BTreeMap::new();
            m.insert("holder".into(), Value::String(holder.clone()));
            m
        });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        // Hierarchical 100-checkpoint / 80%-context index maintenance
        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        if self.config.provider_mode == "fake" {
            let summary = format!("已完成指令：{}", snap.directive);
            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: summary.clone(),
                    turn_count: snap.turn_count + 1,
                    compressed: Some(CompressedCheckpoint {
                        summary: summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some("rust-fake-provider".into()),
                        result: Some(summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            let _ = task_close_op(&self.store, task_id, "admin", &[], "succeeded", Some(&summary));
        } else {
            let mut messages = vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "You are HumanAgent running on the Rust Skeleton+Operators+Config runtime. Use tools carefully and provide a concise verified conclusion.".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: snap.directive.clone(),
                    images: snap.images.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ];

            let endpoint = snap
                .provider_id
                .as_deref()
                .and_then(|pid| self.config.providers.get(pid))
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone());

            let cache_key = Some(format!("ha-task-{task_id}"));

            loop {
                if *abort_rx.borrow() {
                    break;
                }
                let req = ModelRequest {
                    endpoint: endpoint.clone(),
                    messages: messages.clone(),
                    tools: Vec::new(),
                    stream: true,
                    cache_key: cache_key.clone(),
                };
                let client = self.client.clone();
                let res = run_with_retry(
                    10,
                    500,
                    |_| {
                        let c = client.clone();
                        let r = req.clone();
                        async move {
                            let mut text = String::new();
                            let mut calls: Vec<ToolCall> = Vec::new();
                            let mut err_opt: Option<RetryError> = None;
                            invoke_model_codec(&c, &r, |evt| match evt {
                                ModelEvent::Completed { text: t, tool_calls, .. } => {
                                    text = t;
                                    calls = tool_calls;
                                }
                                ModelEvent::Error { code, message, retryable } => {
                                    err_opt = Some(RetryError { code, message, retryable });
                                }
                                _ => {}
                            })
                            .await;
                            if let Some(e) = err_opt {
                                Err(e)
                            } else {
                                Ok((text, calls))
                            }
                        }
                    },
                    |_, _, _| {},
                )
                .await;

                match res {
                    Ok((text, tool_calls)) => {
                        messages.push(ModelMessage {
                            role: MessageRole::Assistant,
                            content: text.clone(),
                            images: Vec::new(),
                            tool_calls: tool_calls.clone(),
                            tool_call_id: None,
                        });
                        if tool_calls.is_empty() {
                            let _ = commit_checkpoint(
                                &self.store,
                                task_id,
                                CommitCheckpointInput {
                                    outcome: "succeeded".into(),
                                    summary: text.chars().take(240).collect(),
                                    turn_count: snap.turn_count + 1,
                                    compressed: None,
                                    recovery_state: None,
                                },
                            );
                            break;
                        }
                        let tctx = ToolContext {
                            task_id,
                            agent_key: snap.agent_key.as_deref(),
                            workspace_root: &ws_root,
                            logs_root: Some(&self.config.logs_root),
                            sandbox: &self.config.sandbox,
                        };
                        for call in &tool_calls {
                            if *abort_rx.borrow() {
                                break;
                            }
                            let tr = run_tool_operator(&tctx, call).await;
                            messages.push(ModelMessage {
                                role: MessageRole::Tool,
                                content: tr.output,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: Some(call.call_id.clone()),
                            });
                        }
                    }
                    Err(err) => {
                        let mut m = BTreeMap::new();
                        m.insert("code".into(), Value::String(err.code));
                        m.insert("message".into(), Value::String(err.message));
                        m.insert("retryable".into(), Value::Bool(err.retryable));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.error", m);
                        break;
                    }
                }
            }
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap().tasks.insert(task_id.to_string(), rebuilt);
        }
        {
            let mut st = self.state.write().unwrap();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    pub fn runtime_status(&self) -> Value {
        let st = self.state.read().unwrap();
        let tasks = self.list_tasks(None);
        json!({
            "ok": true,
            "engine": "rust",
            "uptimeMs": self.started_at.elapsed().as_millis() as u64,
            "activeCount": st.active.len(),
            "queuedCount": st.queue.len(),
            "maxConcurrent": self.config.max_concurrent_tasks,
            "maxConcurrentTasks": self.config.max_concurrent_tasks,
            "contextWindowTokens": self.config.context_window_tokens,
            "sandboxMode": self.config.sandbox.mode,
            "tasks": tasks,
        })
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let st = self.state.read().unwrap();
        let global_busy = st.active.len();
        let project_busy = tasks
            .iter()
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
        json!({
            "scope": project_id.unwrap_or("global"),
            "callerAgentKey": caller_agent_key,
            "tasksSummary": {
                "total": tasks.len(),
                "running": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Running).count(),
                "queued": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Queued).count(),
                "succeeded": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Succeeded).count(),
                "stopped": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Stopped).count(),
                "failed": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Failed).count(),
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
        TaskStatus::Created | TaskStatus::Queued => "已入队等待执行",
        TaskStatus::Running => "发出请求等待响应",
        TaskStatus::Waiting => "等待补充信息",
        TaskStatus::Blocked => "受阻待显式协调",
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
